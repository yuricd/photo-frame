use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;

use eframe::egui;

use super::{PhotoFrame, Screen, lock};

const RED: egui::Color32 = egui::Color32::from_rgb(220, 90, 90);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Power {
    #[default]
    Confirm,
    /// Stays here until the system stops the app.
    ShuttingDown,
    Failed(String),
}

enum Press {
    ShutDown,
    Cancel,
}

impl PhotoFrame {
    pub(crate) fn open_power(&mut self) {
        *lock(&self.power) = Power::Confirm;
        self.screen = Screen::Power;
    }

    pub(crate) fn power_ui(&mut self, ui: &mut egui::Ui) {
        let state = lock(&self.power).clone();
        match draw(ui, &state) {
            Some(Press::ShutDown) => self.shut_down(ui.ctx()),
            // Back to the settings page. Its unsaved fields are still in the draft.
            Some(Press::Cancel) => self.screen = Screen::Settings,
            None => {}
        }
    }

    fn shut_down(&self, ctx: &egui::Context) {
        *lock(&self.power) = Power::ShuttingDown;
        ctx.request_repaint();
        let power = Arc::clone(&self.power);
        let ctx = ctx.clone();
        if let Err(err) = thread::Builder::new()
            .name("photo-frame-power".to_string())
            .spawn(move || {
                if let Err(err) = power_off() {
                    *lock(&power) = Power::Failed(err);
                    ctx.request_repaint();
                }
            })
        {
            *lock(&self.power) = Power::Failed(format!("shutdown thread: {err}"));
        }
    }
}

fn draw(ui: &mut egui::Ui, state: &Power) -> Option<Press> {
    let mut press = None;
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.3);
        if *state == Power::ShuttingDown {
            ui.heading("Shutting down…");
            ui.label("When the screen goes dark, wait 10 seconds before unplugging.");
            return;
        }
        ui.heading("Shut down the frame?");
        ui.label("To turn it on again, unplug it and plug it back in.");
        if let Power::Failed(err) = state {
            ui.colored_label(RED, err);
        }
        ui.add_space(24.0);
        for (label, action) in [("Shut down", Press::ShutDown), ("Cancel", Press::Cancel)] {
            if ui
                .add_sized([260.0, 60.0], egui::Button::new(label))
                .clicked()
            {
                press = Some(action);
            }
            ui.add_space(8.0);
        }
    });
    press
}

/// `Ok` means systemd accepted the request. It then stops this app and unmounts the disks.
fn power_off() -> Result<(), String> {
    // A development run must not turn off the developer's computer.
    if cfg!(debug_assertions) {
        return Err("Shutdown is disabled in debug builds.".to_string());
    }
    let output = Command::new("systemctl")
        .args(["--no-ask-password", "poweroff"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("systemctl: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(friendly_error(&String::from_utf8_lossy(&output.stderr)))
    }
}

fn friendly_error(stderr: &str) -> String {
    let lower = stderr.to_lowercase();
    if lower.contains("authentication required") || lower.contains("access denied") {
        return "The frame is not allowed to shut down (polkit rule missing).".to_string();
    }
    let line = stderr.lines().find(|line| !line.trim().is_empty());
    line.unwrap_or("Shutdown failed").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_permission_names_the_polkit_rule() {
        let err =
            friendly_error("Call to PowerOff failed: Interactive authentication required.\nmore\n");
        assert!(err.contains("polkit"), "{err}");
    }

    #[test]
    fn other_errors_show_the_first_line() {
        assert_eq!(friendly_error("\nNo bus\nmore\n"), "No bus");
        assert_eq!(friendly_error(""), "Shutdown failed");
    }
}
