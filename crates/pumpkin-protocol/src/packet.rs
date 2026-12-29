use pumpkin_util::version::JavaMinecraftVersion;

pub trait MultiVersionJavaPacket {
    #[must_use]
    fn to_id(version: JavaMinecraftVersion) -> i32;
}
