use eframe::egui;

use crate::settings_ui::{Key, Layout, key_grid};
use crate::wifi::{Network, Security, Wifi};

use super::{PhotoFrame, Screen, lock};

const MAX_PASSWORD_CHARS: usize = 128;
const RED: egui::Color32 = egui::Color32::from_rgb(220, 90, 90);

#[derive(Default)]
pub(crate) struct WifiForm {
    selected: Option<Network>,
    password: String,
    hidden: bool,
    shift: bool,
    symbols: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Press {
    Rescan,
    Back,
    Pick(Network),
    ToggleHidden,
    Connect,
    Key(Key),
}

impl PhotoFrame {
    pub(crate) fn open_wifi(&mut self) {
        self.wifi_form = WifiForm::default();
        {
            let mut wifi = lock(&self.wifi.wifi);
            wifi.error = None;
            wifi.joined = false;
        }
        self.wifi.scan();
        self.screen = Screen::Wifi;
    }

    /// Back to the settings page. Its unsaved fields are still in the draft.
    fn close_wifi(&mut self) {
        self.wifi_form = WifiForm::default();
        self.screen = Screen::Settings;
    }

    pub(crate) fn wifi_ui(&mut self, ui: &mut egui::Ui) {
        if std::mem::take(&mut lock(&self.wifi.wifi).joined) {
            self.close_wifi();
            ui.ctx().request_repaint();
            return;
        }
        let state = lock(&self.wifi.wifi).clone();
        if self.wifi_form.selected.is_some() && !state.connecting {
            type_keys(ui.ctx(), &mut self.wifi_form);
        }
        match draw(ui, &state, &self.wifi_form) {
            Some(Press::Rescan) => self.wifi.scan(),
            Some(Press::Back) => {
                lock(&self.wifi.wifi).error = None;
                if self.wifi_form.selected.is_some() {
                    self.wifi_form = WifiForm::default();
                } else {
                    self.close_wifi();
                }
            }
            Some(Press::Pick(network)) => {
                lock(&self.wifi.wifi).error = None;
                let open = network.security == Security::Open;
                self.wifi_form = WifiForm {
                    selected: Some(network),
                    ..WifiForm::default()
                };
                if open {
                    self.connect_wifi();
                }
            }
            Some(Press::ToggleHidden) => self.wifi_form.hidden = !self.wifi_form.hidden,
            Some(Press::Connect) => self.connect_wifi(),
            Some(Press::Key(key)) => press_key(&mut self.wifi_form, key),
            None => {}
        }
    }

    fn connect_wifi(&self) {
        if let Some(network) = &self.wifi_form.selected {
            self.wifi.connect(network, &self.wifi_form.password);
        }
    }
}

fn type_keys(ctx: &egui::Context, form: &mut WifiForm) {
    for event in ctx.input(|input| input.events.clone()) {
        match event {
            egui::Event::Text(text) => {
                for ch in text.chars() {
                    press_key(form, Key::Char(ch));
                }
            }
            egui::Event::Key {
                key: egui::Key::Backspace,
                pressed: true,
                ..
            } => press_key(form, Key::Backspace),
            _ => {}
        }
    }
}

fn press_key(form: &mut WifiForm, key: Key) {
    match key {
        Key::Char(ch) => {
            // Wi-Fi passwords are printable ASCII, space included.
            if (' '..='~').contains(&ch) && form.password.len() < MAX_PASSWORD_CHARS {
                form.password.push(ch);
            }
        }
        Key::Backspace => {
            form.password.pop();
        }
        Key::Shift => form.shift = !form.shift,
        Key::Symbols => form.symbols = !form.symbols,
    }
}

fn draw(ui: &mut egui::Ui, state: &Wifi, form: &WifiForm) -> Option<Press> {
    egui::Frame::NONE
        .inner_margin(12.0)
        .fill(egui::Color32::BLACK)
        .show(ui, |ui| match &form.selected {
            Some(network) => draw_password(ui, state, form, network),
            None => draw_list(ui, state),
        })
        .inner
}

fn draw_list(ui: &mut egui::Ui, state: &Wifi) -> Option<Press> {
    let mut press = None;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Choose your Wi-Fi").size(28.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_sized([140.0, 52.0], egui::Button::new("Back"))
                .clicked()
            {
                press = Some(Press::Back);
            }
            let label = if state.scanning {
                "Searching…"
            } else {
                "Search again"
            };
            if ui
                .add_enabled(
                    !state.scanning,
                    egui::Button::new(label).min_size(egui::vec2(160.0, 52.0)),
                )
                .clicked()
            {
                press = Some(Press::Rescan);
            }
        });
    });
    status_line(ui, state);
    if state.networks.is_empty() {
        ui.label(if state.scanning {
            "Searching for networks…"
        } else {
            "No networks found. Move the frame closer to the router and search again."
        });
        return press;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for network in &state.networks {
                let supported = network.security != Security::Unsupported;
                let detail = if network.in_use {
                    "Connected"
                } else {
                    match network.security {
                        Security::Unsupported => "Not supported",
                        Security::Open => "No password",
                        _ => signal_text(network.signal),
                    }
                };
                let button = egui::Button::new(network.ssid.as_str())
                    .right_text(detail)
                    .truncate()
                    .selected(network.in_use)
                    .min_size(egui::vec2(ui.available_width() - 12.0, 56.0));
                if ui.add_enabled(supported, button).clicked() {
                    press = Some(Press::Pick(network.clone()));
                }
            }
        });
    press
}

fn draw_password(
    ui: &mut egui::Ui,
    state: &Wifi,
    form: &WifiForm,
    network: &Network,
) -> Option<Press> {
    let mut press = None;
    let busy = state.connecting;
    let open = network.security == Security::Open;
    ui.add(egui::Label::new(egui::RichText::new(&network.ssid).size(28.0)).truncate());
    if !open {
        ui.horizontal(|ui| {
            ui.add_sized([110.0, 52.0], egui::Label::new("Password"));
            let shown = if form.hidden {
                "*".repeat(form.password.len())
            } else {
                form.password.clone()
            };
            let width = ui.available_width() - 118.0;
            egui::Frame::NONE
                .fill(egui::Color32::from_gray(40))
                .corner_radius(4.0)
                .show(ui, |ui| {
                    ui.add_sized(
                        [width, 52.0],
                        egui::Label::new(egui::RichText::new(tail(&shown)).monospace().size(22.0)),
                    );
                });
            let label = if form.hidden { "Show" } else { "Hide" };
            if ui
                .add_sized([110.0, 52.0], egui::Button::new(label))
                .clicked()
            {
                press = Some(Press::ToggleHidden);
            }
        });
    }
    status_line(ui, state);
    ui.horizontal(|ui| {
        let label = if busy { "Connecting…" } else { "Connect" };
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(label).min_size(egui::vec2(180.0, 52.0)),
            )
            .clicked()
        {
            press = Some(Press::Connect);
        }
        if ui
            .add_enabled(
                !busy,
                egui::Button::new("Back").min_size(egui::vec2(140.0, 52.0)),
            )
            .clicked()
        {
            press = Some(Press::Back);
        }
    });
    if !open {
        ui.add_space(8.0);
        let layout = if form.symbols {
            Layout::Symbols
        } else {
            Layout::Password
        };
        ui.add_enabled_ui(!busy, |ui| {
            if let Some(key) = key_grid(ui, layout, form.shift) {
                press = Some(Press::Key(key));
            }
        });
    }
    press
}

fn status_line(ui: &mut egui::Ui, state: &Wifi) {
    if let Some(err) = &state.error {
        ui.colored_label(RED, err);
    } else if state.connecting {
        ui.label("Connecting. This can take up to a minute.");
    } else if state.online {
        ui.label("The frame is connected.");
    } else {
        ui.label("The frame is not connected.");
    }
}

fn signal_text(signal: u8) -> &'static str {
    match signal {
        0..=34 => "Weak",
        35..=64 => "Good",
        _ => "Strong",
    }
}

/// The end of a long password, which is the part being typed.
fn tail(text: &str) -> String {
    let count = text.chars().count();
    if count <= 48 {
        text.to_string()
    } else {
        format!("…{}", text.chars().skip(count - 47).collect::<String>())
    }
}
