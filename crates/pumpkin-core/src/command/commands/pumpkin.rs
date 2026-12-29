use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::click::ClickEvent;
use pumpkin_util::text::hover::HoverEvent;
use pumpkin_util::text::{TextComponent, color::NamedColor};
use std::borrow::Cow;

use crate::command::argument_builder::{ArgumentBuilder, command};
use crate::command::context::command_context::CommandContext;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};

const DESCRIPTION: &str = "Display information about AeroPumpkin.";
const PERMISSION: &str = "aeropumpkin:command.version";

struct Executor;

const CARGO_PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
const GIT_HASH: &str = env!("GIT_HASH");
const GIT_HASH_FULL: &str = env!("GIT_HASH_FULL");

impl CommandExecutor for Executor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let profile = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };
        let version_line = format!("AeroPumpkin {CARGO_PKG_VERSION} ({GIT_HASH}/{profile})\n");
        let mc_line = format!(
            "Minecraft Java Edition {} (Protocol {})",
            CURRENT_MC_VERSION,
            CURRENT_MC_VERSION.protocol_version()
        );

        let msg = TextComponent::text("")
            .add_child(
                TextComponent::text(version_line.clone())
                    .hover_event(HoverEvent::show_text(TextComponent::text(format!(
                        "Commit: {GIT_HASH_FULL}"
                    ))))
                    .click_event(ClickEvent::CopyToClipboard {
                        value: Cow::from(version_line.trim_end().to_owned()),
                    })
                    .color_named(NamedColor::Green),
            )
            .add_child(
                TextComponent::text(mc_line.clone())
                    .click_event(ClickEvent::CopyToClipboard {
                        value: Cow::from(mc_line),
                    })
                    .color_named(NamedColor::Gold),
            );

        context.source.send_message(msg);
        Ok(1)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Zero),
    ));

    dispatcher.register_with_aliases(
        command("aeropumpkin", DESCRIPTION)
            .requires(PERMISSION)
            .executes(Executor),
        &["version", "pumpkin"],
    );
}
