//! Not upstream, which is a Windows program: Cmd+W closes the window in front and Cmd+M puts it
//! into the Dock, as in every other app of a Mac. There it is a menu that has these keys, and
//! the one winit makes knows neither.

use eframe::egui;
use egui::{Event, Key, Modifiers, Ui, ViewportCommand};

/// For every window that `ctx` draws.
pub fn install(ctx: &egui::Context) {
    ctx.add_plugin(WindowKeys);
}

struct WindowKeys;

impl egui::Plugin for WindowKeys {
    fn debug_name(&self) -> &'static str {
        "window-keys"
    }

    /// Asked once the window is drawn: a shortcut that is typed on the Hotkeys page has taken
    /// its keys by then. The window hears of it as of a click on its red button.
    fn on_end_pass(&mut self, ui: &mut Ui) {
        let pressed = |wanted: Key| {
            ui.input(|i| {
                i.events.iter().any(|event| match event {
                    Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } => *key == wanted && modifiers.matches_exact(Modifiers::COMMAND),
                    _ => false,
                })
            })
        };
        if pressed(Key::W) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
        if pressed(Key::M) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys did nothing in any window of the app.
    #[test]
    fn the_keys_of_every_mac_window_work() {
        let ctx = egui::Context::default();
        install(&ctx);
        let command = Modifiers {
            mac_cmd: true,
            command: true,
            ..Modifiers::NONE
        };
        let asked = |key, modifiers, taken: bool| {
            let event = Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let input = egui::RawInput {
                events: vec![event],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                if taken {
                    ui.input_mut(|i| i.events.clear());
                }
            });
            let window = output.viewport_output.remove(&egui::ViewportId::ROOT);
            output.drop_without_applying_deltas();
            let mut commands = window.unwrap().commands;
            commands.retain(|c| !matches!(c, ViewportCommand::SetTheme(_)));
            commands
        };
        assert_eq!(asked(Key::W, command, false), [ViewportCommand::Close]);
        let minimize = ViewportCommand::Minimized(true);
        assert_eq!(asked(Key::M, command, false), [minimize]);
        // As a shortcut that is being typed, or with other keys, it is something else.
        assert!(asked(Key::W, command, true).is_empty());
        assert!(asked(Key::W, Modifiers::NONE, false).is_empty());
        assert!(asked(Key::W, command | Modifiers::SHIFT, false).is_empty());
    }
}
