use crate::entity::player::Player;
use bitflags::bitflags;
use pumpkin_protocol::java::client::play::{BosseventAction, CBossEvent};
use pumpkin_util::text::TextComponent;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BossbarColor {
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    White,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BossbarDivisions {
    NoDivision,
    Notches6,
    Notches10,
    Notches12,
    Notches20,
}

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct BossbarFlags: u8 {
        const DARKEN_SKY = 0x01;
        const DRAGON_BAR = 0x02;
        const CREATE_FOG = 0x04;
    }
}

#[derive(Clone)]
pub struct Bossbar {
    pub uuid: Uuid,
    pub title: TextComponent,
    pub health: f32,
    pub color: BossbarColor,
    pub division: BossbarDivisions,
    pub flags: BossbarFlags,
}

impl Bossbar {
    #[must_use]
    pub fn new(title: TextComponent) -> Self {
        let uuid = Uuid::new_v4();

        Self {
            uuid,
            title,
            health: 0.0,
            color: BossbarColor::White,
            division: BossbarDivisions::NoDivision,
            flags: BossbarFlags::empty(),
        }
    }
}

/// Extra methods for [`Player`] to send and manage the bossbar.
impl Player {
    pub fn send_bossbar(&self, bossbar: &Bossbar) {
        let boss_action = BosseventAction::Add {
            title: bossbar.title.clone(),
            health: bossbar.health,
            color: (bossbar.color as u8).into(),
            division: (bossbar.division as u8).into(),
            flags: bossbar.flags.bits(),
        };
        self.try_send_client_packet(&CBossEvent::new(&bossbar.uuid, boss_action));
    }

    pub fn remove_bossbar(&self, uuid: Uuid) {
        self.try_send_client_packet(&CBossEvent::new(&uuid, BosseventAction::Remove));
    }

    pub fn update_bossbar_health(&self, uuid: &Uuid, health: f32) {
        self.try_send_client_packet(&CBossEvent::new(
            uuid,
            BosseventAction::UpdateHealth(health),
        ));
    }

    pub fn update_bossbar_title(&self, uuid: &Uuid, title: TextComponent) {
        self.try_send_client_packet(&CBossEvent::new(uuid, BosseventAction::UpdateTile(title)));
    }

    pub fn update_bossbar_style(
        &self,
        uuid: &Uuid,
        color: BossbarColor,
        dividers: BossbarDivisions,
    ) {
        let boss_action = BosseventAction::UpdateStyle {
            color: (color as u8).into(),
            dividers: (dividers as u8).into(),
        };
        self.try_send_client_packet(&CBossEvent::new(uuid, boss_action));
    }

    pub fn update_bossbar_flags(&self, uuid: &Uuid, flags: BossbarFlags) {
        self.try_send_client_packet(&CBossEvent::new(
            uuid,
            BosseventAction::UpdateFlags(flags.bits()),
        ));
    }
}
