//! Continues the Plymouth boot splash, then fades into the app.
//! `splash/photo-frame/photo-frame.script` draws the same scene: keep the numbers equal.

use std::time::{Duration, Instant};

use eframe::egui;

const SPACING: f32 = 52.0;
const SWING: f32 = 14.0;
/// Where the boot splash leaves the bar.
const BOOT_SHARE: f32 = 0.8;

const INTRO: f32 = 0.25;
const FILL_END: f32 = 1.0;
const END: f32 = 1.7;

const DOTS: [&[u8]; 5] = [
    include_bytes!("../splash/photo-frame/dot0.png"),
    include_bytes!("../splash/photo-frame/dot1.png"),
    include_bytes!("../splash/photo-frame/dot2.png"),
    include_bytes!("../splash/photo-frame/dot3.png"),
    include_bytes!("../splash/photo-frame/dot4.png"),
];
const TRACK: &[u8] = include_bytes!("../splash/photo-frame/track.png");
const FILL: &[u8] = include_bytes!("../splash/photo-frame/fill.png");

pub(crate) struct Splash {
    dots: Vec<egui::TextureHandle>,
    track: egui::TextureHandle,
    fill: egui::TextureHandle,
    /// Set on the first painted frame, so slow startup work does not eat the animation.
    started: Option<Instant>,
}

impl Splash {
    /// `None` only if an embedded image is broken. The app then starts without a splash.
    pub(crate) fn new(ctx: &egui::Context) -> Option<Self> {
        Some(Self {
            dots: DOTS
                .iter()
                .map(|png| texture(ctx, png))
                .collect::<Option<_>>()?,
            track: texture(ctx, TRACK)?,
            fill: texture(ctx, FILL)?,
            started: None,
        })
    }

    /// Paint over the whole screen. Returns false once the splash is over.
    pub(crate) fn paint(&mut self, ctx: &egui::Context) -> bool {
        let time = self
            .started
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_secs_f32();
        if time >= END {
            return false;
        }
        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("splash"),
        ));
        let cover = cover(time);
        let alpha = cover * (time / INTRO).min(1.0);
        painter.rect_filled(screen, 0.0, egui::Color32::from_black_alpha(to_u8(cover)));

        let middle = (self.dots.len() - 1) as f32 / 2.0;
        for (i, dot) in self.dots.iter().enumerate() {
            let i = i as f32;
            let wave = (time * 4.0 - i * 0.7).sin();
            let center = egui::pos2(
                screen.center().x + (i - middle) * SPACING,
                screen.top() + screen.height() * 0.45 - wave * SWING,
            );
            image(
                &painter,
                dot,
                egui::Rect::from_center_size(center, dot.size_vec2()),
                1.0,
                alpha * (0.7 + 0.3 * wave),
            );
        }

        let size = self.track.size_vec2();
        let bar = egui::Rect::from_min_size(
            egui::pos2(
                screen.center().x - size.x / 2.0,
                screen.top() + screen.height() * 0.62,
            ),
            size,
        );
        image(&painter, &self.track, bar, 1.0, alpha);
        image(&painter, &self.fill, bar, progress(time), alpha);
        ctx.request_repaint_after(Duration::from_millis(16));
        true
    }
}

/// How much of the app the splash hides: all of it, then less and less.
fn cover(time: f32) -> f32 {
    1.0 - smooth((time - FILL_END) / (END - FILL_END))
}

fn progress(time: f32) -> f32 {
    BOOT_SHARE + (1.0 - BOOT_SHARE) * smooth(time / FILL_END)
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Draws the left `part` of the texture.
fn image(
    painter: &egui::Painter,
    texture: &egui::TextureHandle,
    mut rect: egui::Rect,
    part: f32,
    alpha: f32,
) {
    rect.set_width(rect.width() * part);
    painter.image(
        texture.id(),
        rect,
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(part, 1.0)),
        egui::Color32::from_white_alpha(to_u8(alpha)),
    );
}

fn texture(ctx: &egui::Context, png: &[u8]) -> Option<egui::TextureHandle> {
    let rgba = image::load_from_memory(png).ok()?.to_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    );
    Some(ctx.load_texture("splash", color, egui::TextureOptions::LINEAR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_images_load() {
        assert!(Splash::new(&egui::Context::default()).is_some());
    }

    #[test]
    fn bar_starts_where_boot_left_it_and_fills_before_the_fade() {
        assert_eq!(progress(0.0), BOOT_SHARE);
        assert_eq!(progress(FILL_END), 1.0);
        assert_eq!(cover(FILL_END), 1.0);
        assert_eq!(cover(END), 0.0);
    }
}
