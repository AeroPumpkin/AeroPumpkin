//! Simulated's ropes as Sable runs them: a strand of small bodies, one
//! per point, each joined to the next by a rope joint that lets it come no
//! further than a segment's length and draws it out to it, the ends
//! pinned to their holders' crafts or the world. The rope drapes over
//! what it meets, and a craft at either end feels the other's pull
//! through the segments.

use rapier3d::na::Vector3;
use rapier3d::prelude::*;

use crate::{
    SURROUNDINGS_MARGIN, SURROUNDINGS_REFRESH, SubLevelSystem, Surroundings, SurroundingsRequest,
    Voxel,
};

/// How far a rope point reaches, and what it weighs: Sable's
/// `RopePhysicsObject(points, 0.125)` and `create_rope_body`.
const POINT_RADIUS: f32 = 0.125;
const POINT_MASS: f32 = 0.35;
/// `DimensionPhysics.DEFAULT_UNIVERSAL_DRAG`, on every rope point.
const UNIVERSAL_DRAG: f32 = 0.09;
/// `MIN_BOUND_STIFFNESS` and `MIN_BOUND_DAMPING`: how hard a segment
/// draws out to its full length.
const BOUND_STIFFNESS: f32 = 150.0;
const BOUND_DAMPING: f32 = 10.0;
/// How hard neighbours' relative motion is damped: `damping_strength`.
const NEIGHBOUR_DAMPING: f32 = 18.0;
/// `reattachConstraints`: the damping motors of the free constraint
/// between the two crafts a rope joins.
const TETHER_ANGULAR_DAMPING: f32 = 1.3;
const TETHER_LINEAR_DAMPING: f32 = 0.25;
/// `ServerRopeStrand.SEGMENT_LENGTH`.
const SEGMENT_LENGTH: f32 = 1.0;

/// Where a rope end is held: the holder's attachment point, in the
/// sub-level's own frame, or in the world's without a sub-level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RopeEnd {
    pub sub_level: Option<u32>,
    pub anchor: [f32; 3],
}

/// A strand as its holder describes it every tick.
///
/// The points stand from the start holder to the end; the ends say where
/// they are held, and the first segment, the winch's, how far it reaches
/// (0 to 1).
#[derive(Debug, Clone, PartialEq)]
pub struct RopeStrand {
    pub id: u128,
    pub points: Vec<[f32; 3]>,
    pub start: RopeEnd,
    pub end: RopeEnd,
    pub first_segment: f32,
}

/// A rope point meets sub-levels and the static world, never another
/// point: Sable's `ROPE_GROUP`, in Pumpkin's groups.
fn rope_groups() -> InteractionGroups {
    InteractionGroups::new(Group::GROUP_3, Group::GROUP_1 | Group::GROUP_2)
}
/// An end point sits in its holder's block, inside the craft: it meets
/// nothing, or the contact would fight the joint that holds it.
const fn rope_end_groups() -> InteractionGroups {
    InteractionGroups::new(Group::GROUP_3, Group::empty())
}

/// The bodies and joints the scene carries for one strand.
#[derive(Debug, Default)]
pub struct Rope {
    /// From the start holder to the end.
    points: Vec<RigidBodyHandle>,
    /// `segments[i]` joins `points[i]` to `points[i + 1]`; the first is
    /// the winch's, as long as `first_segment`.
    segments: Vec<ImpulseJointHandle>,
    dampers: Vec<ImpulseJointHandle>,
    start: Option<ImpulseJointHandle>,
    end: Option<ImpulseJointHandle>,
    /// The free constraint between the two crafts, when they differ.
    tether: Option<ImpulseJointHandle>,
    first_segment: f32,
    /// Static world cells loaded around this rope's points so it collides with
    /// terrain even when not inside a sub-level's surroundings box.
    surroundings: Option<Surroundings>,
    refresh: bool,
}

impl Rope {
    fn joints(&mut self) -> impl Iterator<Item = ImpulseJointHandle> + use<'_> {
        self.segments
            .drain(..)
            .chain(self.dampers.drain(..))
            .chain(self.start.take())
            .chain(self.end.take())
            .chain(self.tether.take())
    }
}

/// A segment's joint, Sable's `add_rope_joint`: a rope joint, whose
/// coupled linear axes make its limit the distance between the points, no
/// further than the segment's length, with a motor drawing them out to it.
fn segment_joint(length: f32) -> GenericJoint {
    let mut joint = GenericJointBuilder::new(JointAxesMask::empty())
        .coupled_axes(JointAxesMask::LIN_AXES)
        .build();
    set_segment_length(&mut joint, length);
    joint
}

/// `setRopeFirstSegmentLength`: how far a segment's joint lets its points
/// come apart, and where its motor draws them.
fn set_segment_length(joint: &mut GenericJoint, length: f32) {
    joint.set_limits(JointAxis::LinX, [0.0, length]);
    joint.set_motor_position(JointAxis::LinX, length, BOUND_STIFFNESS, BOUND_DAMPING);
}

/// The damper that follows a segment: each end's motion towards or away
/// from the other is slowed.
fn damper_joint() -> GenericJoint {
    let mut joint = GenericJointBuilder::new(JointAxesMask::empty()).build();
    for axis in [JointAxis::LinX, JointAxis::LinY, JointAxis::LinZ] {
        joint.set_motor_velocity(axis, 0.0, NEIGHBOUR_DAMPING);
    }
    joint
}

/// Joins `points` into a strand's segments and dampers, the first segment
/// `first_segment` long.
fn join(
    points: &[RigidBodyHandle],
    joints: &mut ImpulseJointSet,
    first_segment: f32,
) -> (Vec<ImpulseJointHandle>, Vec<ImpulseJointHandle>) {
    let mut segments = Vec::with_capacity(points.len().saturating_sub(1));
    let mut dampers = Vec::with_capacity(segments.capacity());
    for (index, pair) in points.windows(2).enumerate() {
        let length = if index == 0 {
            first_segment
        } else {
            SEGMENT_LENGTH
        };
        segments.push(joints.insert(pair[0], pair[1], segment_joint(length), true));
        dampers.push(joints.insert(pair[0], pair[1], damper_joint(), true));
    }
    (segments, dampers)
}

fn remove_body(system: &mut SubLevelSystem, body: RigidBodyHandle) {
    system.bodies.remove(
        body,
        &mut system.islands,
        &mut system.colliders,
        &mut system.impulse_joints,
        &mut system.multibody_joints,
        true,
    );
}

impl SubLevelSystem {
    /// Replaces the ropes the scene carries: a strand new to the scene
    /// gets its bodies where its points stand; one that stays keeps them,
    /// and takes points added at its start or gives up points taken from
    /// there, as a winch winds; a strand left out goes with its bodies.
    pub fn set_ropes(&mut self, strands: &[RopeStrand]) {
        let gone: Vec<u128> = self
            .ropes
            .keys()
            .filter(|id| !strands.iter().any(|strand| strand.id == **id))
            .copied()
            .collect();
        for id in gone {
            let Some(mut rope) = self.ropes.remove(&id) else {
                continue;
            };
            if let Some(surroundings) = rope.surroundings.take() {
                self.release_static_cells(surroundings.cells);
            }
            for joint in rope.joints() {
                self.impulse_joints.remove(joint, false);
            }
            for point in rope.points.drain(..) {
                remove_body(self, point);
            }
        }
        for strand in strands {
            if self.ropes.contains_key(&strand.id) {
                let mut rope = self.ropes.remove(&strand.id).unwrap_or_default();
                self.sync_rope(&mut rope, strand);
                self.ropes.insert(strand.id, rope);
            } else {
                self.spawn_rope(strand);
            }
        }
    }

    fn spawn_rope(&mut self, strand: &RopeStrand) {
        if strand.points.is_empty() {
            return;
        }
        let last = strand.points.len() - 1;
        let mut points = Vec::with_capacity(strand.points.len());
        for (index, point) in strand.points.iter().enumerate() {
            points.push(self.spawn_point(*point, index == 0 || index == last));
        }
        let (segments, dampers) = join(&points, &mut self.impulse_joints, strand.first_segment);
        let mut rope = Rope {
            points,
            segments,
            dampers,
            start: None,
            end: None,
            tether: None,
            first_segment: strand.first_segment,
            surroundings: None,
            refresh: false,
        };
        self.attach_rope(&mut rope, &strand.start, &strand.end);
        self.ropes.insert(strand.id, rope);
    }

    /// A rope point: a small body that turns not, feels gravity and the
    /// universal drag, and meets what its groups say.
    fn spawn_point(&mut self, at: [f32; 3], an_end: bool) -> RigidBodyHandle {
        let body = self.bodies.insert(
            RigidBodyBuilder::dynamic()
                .translation(Vector3::new(at[0], at[1], at[2]))
                .lock_rotations()
                .linear_damping(UNIVERSAL_DRAG)
                .angular_damping(UNIVERSAL_DRAG)
                .gravity_scale(1.0),
        );
        let collider = ColliderBuilder::cuboid(POINT_RADIUS, POINT_RADIUS, POINT_RADIUS)
            .mass(POINT_MASS)
            .friction(0.15)
            .collision_groups(if an_end {
                rope_end_groups()
            } else {
                rope_groups()
            })
            .build();
        self.colliders
            .insert_with_parent(collider, body, &mut self.bodies);
        body
    }

    /// Brings a strand's bodies in line with its holder's description.
    fn sync_rope(&mut self, rope: &mut Rope, strand: &RopeStrand) {
        let difference = strand.points.len() as isize - rope.points.len() as isize;
        if difference > 0 {
            // Points won at the start, where the winch pays out.
            let added = difference as usize;
            let mut won = Vec::with_capacity(added);
            for point in &strand.points[..added] {
                won.push(self.spawn_point(*point, false));
            }
            // The old first point is no longer an end: it meets the
            // world again, and the new one does not.
            self.meet_the_world(rope.points.first(), true);
            self.meet_the_world(won.first(), false);
            for joint in rope.joints() {
                self.impulse_joints.remove(joint, false);
            }
            rope.points.splice(..0, won);
            let (segments, dampers) =
                join(&rope.points, &mut self.impulse_joints, strand.first_segment);
            (rope.segments, rope.dampers) = (segments, dampers);
        } else if difference < 0 {
            // Points wound in at the start.
            let taken = (-difference) as usize;
            for joint in rope
                .segments
                .drain(..taken)
                .chain(rope.dampers.drain(..taken))
            {
                self.impulse_joints.remove(joint, false);
            }
            for point in rope.points.drain(..taken) {
                remove_body(self, point);
            }
            self.meet_the_world(rope.points.first(), false);
        }
        // `prePhysicsTick`: the winch's segment reaches as far as the
        // winch has let it.
        if rope.first_segment != strand.first_segment
            && let Some(first) = rope.segments.first()
            && let Some(joint) = self.impulse_joints.get_mut(*first, false)
        {
            set_segment_length(&mut joint.data, strand.first_segment);
        }
        rope.first_segment = strand.first_segment;
        for joint in rope
            .start
            .take()
            .into_iter()
            .chain(rope.end.take())
            .chain(rope.tether.take())
        {
            self.impulse_joints.remove(joint, false);
        }
        self.attach_rope(rope, &strand.start, &strand.end);
    }

    /// Whether a point's body meets the world (`true`) or nothing.
    fn meet_the_world(&mut self, point: Option<&RigidBodyHandle>, meets: bool) {
        let Some(collider) = point
            .and_then(|point| self.bodies.get(*point))
            .and_then(|body| body.colliders().first().copied())
            .and_then(|collider| self.colliders.get_mut(collider))
        else {
            return;
        };
        collider.set_collision_groups(if meets {
            rope_groups()
        } else {
            rope_end_groups()
        });
    }

    /// Pins the strand's first and last points to their ends, and, when
    /// the ends are two different crafts, joins those with the free
    /// constraint Simulated gives them.
    fn attach_rope(&mut self, rope: &mut Rope, start: &RopeEnd, end: &RopeEnd) {
        let (Some(&first), Some(&last)) = (rope.points.first(), rope.points.last()) else {
            return;
        };
        let body_of = |end: &RopeEnd| {
            end.sub_level
                .and_then(|id| self.active_body_of(id))
                .unwrap_or(self.ground)
        };
        let (start_body, end_body) = (body_of(start), body_of(end));
        rope.start = Some(
            self.impulse_joints.insert(
                start_body,
                first,
                SphericalJointBuilder::new()
                    .local_anchor1(Point::from(start.anchor))
                    .local_anchor2(Point::origin())
                    .build(),
                true,
            ),
        );
        rope.end = Some(
            self.impulse_joints.insert(
                end_body,
                last,
                SphericalJointBuilder::new()
                    .local_anchor1(Point::from(end.anchor))
                    .local_anchor2(Point::origin())
                    .build(),
                true,
            ),
        );
        if start_body != end_body {
            let mut tether = GenericJointBuilder::new(JointAxesMask::empty())
                .local_anchor1(Point::from(start.anchor))
                .local_anchor2(Point::from(end.anchor))
                .build();
            for axis in [JointAxis::AngX, JointAxis::AngY, JointAxis::AngZ] {
                tether.set_motor_velocity(axis, 0.0, TETHER_ANGULAR_DAMPING);
            }
            for axis in [JointAxis::LinX, JointAxis::LinY, JointAxis::LinZ] {
                tether.set_motor_velocity(axis, 0.0, TETHER_LINEAR_DAMPING);
            }
            rope.tether = Some(
                self.impulse_joints
                    .insert(start_body, end_body, tether, true),
            );
        }
    }

    /// Where a strand's points stand, from its start to its end.
    #[must_use]
    pub fn rope_points(&self, id: u128) -> Vec<[f32; 3]> {
        let Some(rope) = self.ropes.get(&id) else {
            return Vec::new();
        };
        rope.points
            .iter()
            .filter_map(|point| self.bodies.get(*point))
            .map(|body| (*body.translation()).into())
            .collect()
    }

    /// Whether a strand of that id stands in the scene.
    #[must_use]
    pub fn has_rope(&self, id: u128) -> bool {
        self.ropes.contains_key(&id)
    }

    /// Ropes whose static-world surroundings are missing, invalidated by a
    /// block edit, or no longer reach around their points.
    pub fn take_rope_surroundings_requests(&mut self) -> Vec<(u128, SurroundingsRequest)> {
        let mut requests = Vec::new();
        for (&id, rope) in &mut self.ropes {
            let mut min = [f32::INFINITY; 3];
            let mut max = [f32::NEG_INFINITY; 3];
            let mut any = false;
            for &handle in &rope.points {
                let Some(body) = self.bodies.get(handle) else {
                    continue;
                };
                let t = body.translation();
                for axis in 0..3 {
                    min[axis] = min[axis].min(t[axis] - POINT_RADIUS);
                    max[axis] = max[axis].max(t[axis] + POINT_RADIUS);
                }
                any = true;
            }
            if !any {
                continue;
            }
            let left_behind = rope.surroundings.as_ref().is_none_or(|surroundings| {
                let region = surroundings.region;
                (0..3).any(|axis| {
                    min[axis] < region.min[axis] as f32 + SURROUNDINGS_REFRESH
                        || max[axis] > region.max[axis] as f32 + 1.0 - SURROUNDINGS_REFRESH
                })
            });
            if !left_behind && !rope.refresh {
                continue;
            }
            let request = SurroundingsRequest {
                min: [
                    (min[0] - SURROUNDINGS_MARGIN).floor() as i32,
                    (min[1] - SURROUNDINGS_MARGIN).floor() as i32,
                    (min[2] - SURROUNDINGS_MARGIN).floor() as i32,
                ],
                max: [
                    (max[0] + SURROUNDINGS_MARGIN).ceil() as i32,
                    (max[1] + SURROUNDINGS_MARGIN).ceil() as i32,
                    (max[2] + SURROUNDINGS_MARGIN).ceil() as i32,
                ],
            }
            .aligned();
            rope.refresh = false;
            requests.push((id, request));
        }
        requests
    }

    /// Delivers sampled world terrain for rope `id` into the shared static-cell
    /// pool so rope points collide with ground and walls.
    pub fn set_rope_surroundings(
        &mut self,
        id: u128,
        request: SurroundingsRequest,
        voxels: &[Voxel],
    ) -> bool {
        let Some(old_cells) = self
            .ropes
            .get_mut(&id)
            .map(|rope| rope.surroundings.take().map(|s| s.cells))
        else {
            return false;
        };
        let (cells, liquids) = self.install_static_cells(request, voxels);
        if let Some(cells) = old_cells {
            self.release_static_cells(cells);
        }
        if let Some(rope) = self.ropes.get_mut(&id) {
            rope.surroundings = Some(Surroundings {
                region: request,
                cells,
                liquids,
                liquid_bounds: None,
            });
            true
        } else {
            self.release_static_cells(cells);
            false
        }
    }

    /// Marks any rope whose surroundings cover `pos` to resample static cells.
    pub(crate) fn note_rope_edit(&mut self, pos: [i32; 3]) {
        for rope in self.ropes.values_mut() {
            if rope.surroundings.as_ref().is_some_and(|surroundings| {
                (0..3).all(|axis| {
                    pos[axis] >= surroundings.region.min[axis]
                        && pos[axis] <= surroundings.region.max[axis]
                })
            }) {
                rope.refresh = true;
            }
        }
    }
}
