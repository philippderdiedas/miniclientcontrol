//! Settings the operator can change at runtime, and how they relate to the
//! command line.
//!
//! ## The command line always wins
//!
//! A flag that was actually passed pins that setting: the admin UI shows it as
//! locked and refuses to change it. Anything not passed falls back to the stored
//! value and stays editable.
//!
//! Two reasons. The obvious one is that whoever wrote the unit file meant it.
//! The load-bearing one is recovery: an operator who enables basic auth in the
//! UI and then forgets the password would otherwise have locked themselves out
//! of the only place that can undo it. With this precedence, adding
//! `--basic-auth-user/--basic-auth-password` to the command line always gets
//! them back in.
//!
//! Passwords are stored as a PBKDF2 hash rather than plaintext, so a copy of the
//! database is not a copy of the credentials.

use std::num::NonZeroU32;

use base64::Engine;
use rand::Rng;
use ring::pbkdf2;
use serde::{Deserialize, Serialize};

use crate::models::{Args, CastAuth};

static PBKDF2_ALG: pbkdf2::Algorithm = pbkdf2::PBKDF2_HMAC_SHA256;
const PBKDF2_ITERATIONS: u32 = 120_000;

const KEY_CAST_ENABLED: &str = "cast_enabled";
const KEY_GUEST_PAGES: &str = "guest_pages_enabled";
const KEY_CAST_AUTH: &str = "cast_auth";
const KEY_CAST_CODE: &str = "cast_code";
const KEY_CAST_QR_TARGET: &str = "cast_qr_target";
const KEY_OVERLAY: &str = "overlay_config";
const KEY_LOCALE: &str = "locale";

/// Overlay images travel base64-encoded inside every apply, so this caps what one
/// costs. Generous for a logo, small enough that a re-apply stays cheap on a Pi.
pub const OVERLAY_IMAGE_MAX_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug)]
pub struct AppSettings {
    pub cast_enabled: bool,
    /// Whether a guest may put a web page on the display.
    ///
    /// Independent of `cast_enabled`: rendering a page costs the device almost
    /// nothing while WebRTC costs it a great deal, so a display too weak to
    /// receive a cast can still sensibly be given a page.
    pub guest_pages_enabled: bool,
    pub cast_auth: CastAuth,
    pub cast_code: String,
    /// What the QR drawn on a screen points at.
    pub cast_qr_target: CastQrTarget,
    /// The badge drawn on top of whatever is playing.
    pub overlay: Overlay,
    /// BCP-47 tag for the dates and times the display shows. Empty means
    /// "whatever the display browser would use on its own", which follows from
    /// `--browser-language`.
    pub locale: String,
}

/// What the QR drawn on a screen points at.
///
/// One setting for the venue, read by both drawers -- the overlay QR and the
/// idle page's invitation -- so the two cannot disagree. Not part of the overlay
/// configuration, because the idle page draws its own invitation without
/// consulting it and would need the same rule a second time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CastQrTarget {
    /// `…/?screen=<name>` -- the screen the guest is standing in front of.
    #[default]
    Screen,
    /// the bare guest URL; the page offers the list.
    Chooser,
}

/// Where the overlay box sits: a rectangle on the same 24x24 grid the layout
/// widgets use. The box keeps its natural size and centres inside this region;
/// the region's width caps the content (text wraps, a QR or image scales down),
/// which is what the old `max_width` did. It replaces the fixed corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayRegion {
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
}

impl Default for OverlayRegion {
    /// bottom-right, the corner the overlay defaulted to.
    fn default() -> Self {
        Self { x: 18, y: 20, w: 6, h: 4 }
    }
}

impl OverlayRegion {
    /// The corner-name -> region table. The corner migration below reads it, and
    /// `web/layout-editor.js`'s `OVERLAY_PRESETS` mirrors it for its preset
    /// buttons -- keep the two in step. (The editor adds a "Mitte" preset,
    /// {9,10,6,4}, that no legacy corner maps to.)
    pub const PRESETS: &'static [(&'static str, OverlayRegion)] = &[
        ("top-left", OverlayRegion { x: 0, y: 0, w: 6, h: 4 }),
        ("top-center", OverlayRegion { x: 9, y: 0, w: 6, h: 4 }),
        ("top-right", OverlayRegion { x: 18, y: 0, w: 6, h: 4 }),
        ("bottom-left", OverlayRegion { x: 0, y: 20, w: 6, h: 4 }),
        ("bottom-center", OverlayRegion { x: 9, y: 20, w: 6, h: 4 }),
        ("bottom-right", OverlayRegion { x: 18, y: 20, w: 6, h: 4 }),
    ];

    /// Clamp into the grid rather than reject: nonsense here is visible on a
    /// screen nobody is standing in front of, so it is pulled into range.
    pub fn sanitized(self) -> Self {
        let x = self.x.min(23);
        let y = self.y.min(23);
        let w = self.w.clamp(1, 24 - x);
        let h = self.h.clamp(1, 24 - y);
        Self { x, y, w, h }
    }

    /// The region a legacy corner name maps to; an unknown one falls back to the
    /// default, the same forgiving call an unknown corner always got.
    fn for_corner(name: &str) -> Self {
        Self::PRESETS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, r)| *r)
            .unwrap_or_default()
    }
}

/// What the overlay shows and where.
///
/// Stored as one JSON blob rather than a column per field: it is a handful of
/// presentation knobs that only ever travel together, and the display runtime is
/// the only thing that interprets them. The server validates the ranges it can
/// (a nonsense size or a region off the grid would be visible on the screen and
/// awkward to undo from a page nobody can read) and otherwise passes it through.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Overlay {
    pub enabled: bool,
    pub text: String,
    /// An uploaded asset, referenced the way the playlist references one.
    pub image_asset_id: Option<i64>,
    pub show_clock: bool,
    pub show_seconds: bool,
    pub show_date: bool,
    pub qr_text: String,
    /// `"text"` uses `qr_text`; `"cast"` uses the screen-share URL, resolved when
    /// the overlay is drawn.
    ///
    /// A resolved source rather than a typed one because that URL is not stable:
    /// `--public-url` decides its shape, an occupied `--cast-tls-port` moves it to
    /// the next free port, and the LAN address changes on a DHCP lease. A typed
    /// copy would go quietly wrong on a screen nobody is checking.
    pub qr_source: String,
    pub qr_label: String,
    /// Take the overlay off the screen while somebody is casting.
    ///
    /// The operator's call, not the guest's: the overlay is the venue's own
    /// statement, so a presenter cannot clear the house message -- but a venue
    /// that would rather not draw on someone's slides can say so once.
    pub hide_during_cast: bool,
    /// Which screens the global overlay is drawn on. **Empty means every screen**
    /// (the historical behaviour, and the venue-wide default); a non-empty list
    /// restricts it to the named displays. An item's own overlay is unaffected --
    /// it appears wherever its playlist item plays, which is already a screen
    /// choice. A name that matches no declared screen is inert, not an error, the
    /// same forgiveness the rest of the overlay gets.
    #[serde(default)]
    pub screens: Vec<String>,
    /// Where the box sits on the 24x24 grid. Replaces the fixed corner, and
    /// subsumes the old `margin` (a region names an absolute place) and
    /// `max_width` (the region's width is the cap).
    pub region: OverlayRegion,
    /// vmin, so one setting reads the same on a 1080p panel and a portrait 4K one.
    pub size: f32,
    pub qr_size: f32,
    /// How the content is sized inside the drawn box. `"manual"` keeps the
    /// historical behaviour -- `size` is the font size and the knobs below set
    /// the spacing by hand -- and `"auto"` measures the rendered content and
    /// scales it so it fills the box (to `fill` percent), which is what makes a
    /// box the operator resized hold its content without retuning `size`.
    pub fit: String,
    /// Auto-fit only: how much of the box the content fills, in percent. The rest
    /// is the breathing room around it, which is why auto mode ignores `padding`.
    pub fill: f32,
    /// Manual only, all in em (so they scale with `size`): the box's inner
    /// padding, the gap between stacked layers, and the cap on the icon's height.
    pub padding: f32,
    pub gap: f32,
    pub icon_max: f32,
    /// Manual only: how the content aligns inside the box -- `"center"`,
    /// `"left"` or `"right"`. Auto-fit is always centred.
    pub align: String,
    /// Legacy corner and its spacing, folded into `region` on load and never
    /// written again. Inputs only: an old stored config carries them, a new one
    /// carries `region`.
    #[serde(default, skip_serializing)]
    pub position: Option<String>,
    #[serde(default, skip_serializing)]
    pub margin: Option<f32>,
    #[serde(default, skip_serializing)]
    pub max_width: Option<f32>,
    /// Box background, as a colour and an alpha rather than a CSS string: the
    /// browser drops an invalid declaration without a word, so a typo in a string
    /// would mean a box with no background and no error anywhere.
    pub background_color: String,
    pub background_alpha: f32,
    /// No box at all -- the content sits directly on the page. Its own flag
    /// rather than alpha 0, because it also drops the padding and the corners.
    pub plain: bool,
    /// Escape hatch, used verbatim when set: gradients and the like. Validated to
    /// be a *value* and nothing more, so it cannot end the declaration and
    /// rewrite the rest of the box's stylesheet.
    pub background_css: String,
    pub color: String,
    pub color_alpha: f32,
    /// Legacy `rgba(...)`/hex string, migrated into the fields above on load and
    /// never written again.
    #[serde(skip_serializing)]
    pub background: Option<String>,
    /// Legacy whole-box opacity. Folded into the two alphas: one word for two
    /// different things is a trap, and washed-out text on signage is rarely what
    /// anybody wanted.
    #[serde(skip_serializing)]
    pub opacity: Option<f32>,
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            enabled: false,
            text: String::new(),
            image_asset_id: None,
            show_clock: false,
            show_seconds: false,
            show_date: false,
            qr_text: String::new(),
            qr_source: "text".to_string(),
            qr_label: String::new(),
            hide_during_cast: false,
            screens: Vec::new(),
            region: OverlayRegion::default(),
            size: 2.4,
            qr_size: 14.0,
            // Manual by default, with the knobs set to exactly what the runtime
            // used to hardcode, so an overlay configured before this existed looks
            // the same until the operator switches it to auto-fit.
            fit: "manual".to_string(),
            fill: 90.0,
            padding: 0.5,
            gap: 0.5,
            icon_max: 6.0,
            align: "center".to_string(),
            position: None,
            margin: None,
            max_width: None,
            background_color: "#000000".to_string(),
            background_alpha: 0.65,
            plain: false,
            background_css: String::new(),
            color: "#ffffff".to_string(),
            color_alpha: 1.0,
            background: None,
            opacity: None,
        }
    }
}

/// A playlist item's own overlay.
///
/// By default it is drawn *in addition* to the global one; with `override_global`
/// it stands in its place for this item. Content, a region and a text colour as
/// before -- and, since an item can now carry its own box, its own sizing and
/// fit. The box background still comes from the global overlay, so the house box
/// keeps one look even when an item sets its own size.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemOverlay {
    pub enabled: bool,
    /// Replace the global overlay on this item instead of drawing beside it. The
    /// global layer is then left off this screen for as long as the item shows.
    pub override_global: bool,
    pub text: String,
    pub image_asset_id: Option<i64>,
    pub show_clock: bool,
    pub show_seconds: bool,
    pub show_date: bool,
    pub qr_text: String,
    /// `"text"` uses `qr_text`; `"cast"` resolves the screen-share URL, exactly as
    /// the global overlay does -- so an item can stand in fully for it.
    pub qr_source: String,
    pub qr_label: String,
    /// The item's own box region on the 24x24 grid. `None` means "wherever the
    /// global overlay is", which puts both in one box (or, when overriding, takes
    /// the global overlay's place).
    pub region: Option<OverlayRegion>,
    /// Legacy corner, folded into `region` on load and never written again.
    #[serde(default, skip_serializing)]
    pub position: Option<String>,
    /// Sizing and fit for the item's own box, mirroring the global overlay's. They
    /// apply when the item draws a box of its own -- its own region, or an
    /// override -- and are ignored when it shares the global overlay's box, where
    /// the first layer (the global one) decides the style.
    pub fit: String,
    pub fill: f32,
    /// `None` inherits the global overlay's size. An item overlay stored before
    /// items carried their own sizing has no `size`/`qr_size` key, so it followed
    /// the global then -- and keeps following it now, instead of silently jumping
    /// to the default after an upgrade. A value set through the editor overrides it.
    pub size: Option<f32>,
    pub qr_size: Option<f32>,
    pub padding: f32,
    pub gap: f32,
    pub icon_max: f32,
    pub align: String,
    /// Text colour for the box this item lands in.
    ///
    /// Empty means "the global overlay's colour", the same way an empty
    /// `position` means "wherever the global overlay is".
    ///
    /// In a *shared* box it recolours the box, not just this layer: the case it
    /// exists for is one bright page in an otherwise dark playlist, where what
    /// becomes unreadable is the global overlay's white clock. In the item's own
    /// box (or an override) it is simply that box's text colour.
    pub color: String,
}

impl Default for ItemOverlay {
    fn default() -> Self {
        // The style fields mirror the global overlay's defaults, so an item that
        // only fills in content looks like the global box it is modelled on.
        Self {
            enabled: false,
            override_global: false,
            text: String::new(),
            image_asset_id: None,
            show_clock: false,
            show_seconds: false,
            show_date: false,
            qr_text: String::new(),
            qr_source: "text".to_string(),
            qr_label: String::new(),
            region: None,
            position: None,
            fit: "manual".to_string(),
            fill: 90.0,
            size: None,
            qr_size: None,
            padding: 0.5,
            gap: 0.5,
            icon_max: 6.0,
            align: "center".to_string(),
            color: String::new(),
        }
    }
}

impl ItemOverlay {
    pub fn sanitized(mut self) -> Self {
        // A legacy corner folds into `region`; an empty one meant "join the
        // global box", which is now `None`.
        if let Some(corner) = self.position.take() {
            if self.region.is_none() && !corner.is_empty() {
                self.region = Some(OverlayRegion::for_corner(&corner));
            }
        }
        self.region = self.region.map(OverlayRegion::sanitized);
        sanitize_qr_source(&mut self.qr_source);
        // `size`/`qr_size` are optional (`None` inherits the global's); clamp the
        // value when there is one through the same shared helper as the global so
        // the two cannot drift, and leave the inherit state alone.
        let mut size = self.size.unwrap_or(2.4);
        let mut qr_size = self.qr_size.unwrap_or(14.0);
        clamp_overlay_style(
            &mut self.fit, &mut self.fill, &mut size, &mut qr_size,
            &mut self.padding, &mut self.gap, &mut self.icon_max, &mut self.align,
        );
        self.size = self.size.map(|_| size);
        self.qr_size = self.qr_size.map(|_| qr_size);
        // Falls back to the global colour rather than being refused: the same
        // call an unknown corner gets. A stored colour that is ignored is better
        // than an error on a screen nobody is standing in front of.
        if !self.color.is_empty() && !is_hex_colour(&self.color) {
            self.color = String::new();
        }
        self.text = self.text.chars().take(500).collect();
        self.qr_text = self.qr_text.chars().take(500).collect();
        self.qr_label = self.qr_label.chars().take(100).collect();
        self
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.image_asset_id.is_none()
            && !self.show_clock
            && !self.show_date
            && !self.draws_qr()
    }

    /// Whether this item's QR would draw: a cast source always offers one, a text
    /// source only when there is text. Mirrors the global overlay's rule.
    pub fn draws_qr(&self) -> bool {
        match self.qr_source.as_str() {
            "cast" => true,
            _ => !self.qr_text.trim().is_empty(),
        }
    }

    /// Whether this item contributes a layer of its own.
    pub fn draws(&self) -> bool {
        self.enabled && !self.is_empty()
    }

    /// Whether this item overrides the colour of the box it lands in.
    ///
    /// Apart from `draws` on purpose: a colour with no text or QR beside it is a
    /// bright page asking for a readable house clock and nothing else, and
    /// answering that with an empty box would be worse than answering nothing.
    pub fn recolours(&self) -> bool {
        self.enabled && !self.color.is_empty()
    }

    /// Whether this is worth storing at all.
    pub fn matters(&self) -> bool {
        self.draws() || self.recolours()
    }
}

pub(crate) fn is_hex_colour(value: &str) -> bool {
    let Some(digits) = value.strip_prefix('#') else {
        return false;
    };
    matches!(digits.len(), 3 | 6 | 8) && digits.chars().all(|c| c.is_ascii_hexdigit())
}

/// A colour as `(#rrggbb, alpha)`, for the shapes an operator could plausibly
/// have typed into the old free-text field.
///
/// `None` means "not a plain colour" -- a gradient, say -- and the caller keeps
/// the string as the escape-hatch value rather than discarding what was on
/// screen.
fn parse_colour(raw: &str) -> Option<(String, f32)> {
    let raw = raw.trim();

    if let Some(digits) = raw.strip_prefix('#') {
        if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let expand = |c: char| {
            let d = c.to_digit(16)? as u8;
            Some(d * 17)
        };
        let (rgb, alpha) = match digits.len() {
            3 => {
                let mut it = digits.chars();
                let r = expand(it.next()?)?;
                let g = expand(it.next()?)?;
                let b = expand(it.next()?)?;
                ([r, g, b], 1.0)
            }
            6 | 8 => {
                let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
                let rgb = [byte(0)?, byte(2)?, byte(4)?];
                let alpha = if digits.len() == 8 {
                    byte(6)? as f32 / 255.0
                } else {
                    1.0
                };
                (rgb, alpha)
            }
            _ => return None,
        };
        return Some((format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]), alpha));
    }

    let lower = raw.to_ascii_lowercase();
    let body = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = body.split(',').map(str::trim).collect();
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let channel = |part: &str| -> Option<u8> {
        // Percentages exist in CSS but nobody typed them into this field, and
        // guessing wrong is worse than falling back to the escape hatch.
        part.parse::<f32>().ok().map(|v| v.clamp(0.0, 255.0) as u8)
    };
    let r = channel(parts[0])?;
    let g = channel(parts[1])?;
    let b = channel(parts[2])?;
    let alpha = match parts.get(3) {
        Some(value) => value.parse::<f32>().ok()?.clamp(0.0, 1.0),
        None => 1.0,
    };
    Some((format!("#{:02x}{:02x}{:02x}", r, g, b), alpha))
}

/// Keep a raw CSS value a *value*.
///
/// It is interpolated into a declaration inside the overlay's own stylesheet, so
/// a `;` or a `}` would let whoever typed it rewrite the rest of the box. That is
/// only ever their own box -- shadow styles do not reach the page -- but a
/// stylesheet nobody can see breaking is worth not allowing at all.
fn sanitize_css_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let forbidden = |c: char| matches!(c, ';' | '{' | '}' | '<' | '>' | '@' | '\\' | '"' | '\'');
    if trimmed.len() > 200 || trimmed.contains(forbidden) || trimmed.contains("*/") {
        return String::new();
    }
    trimmed.to_string()
}

fn sanitize_fit(fit: &mut String) {
    if !matches!(fit.as_str(), "manual" | "auto") {
        *fit = "manual".to_string();
    }
}

fn sanitize_align(align: &mut String) {
    if !matches!(align.as_str(), "center" | "left" | "right") {
        *align = "center".to_string();
    }
}

fn sanitize_qr_source(source: &mut String) {
    if !matches!(source.as_str(), "text" | "cast") {
        *source = "text".to_string();
    }
}

/// Clamp the box sizing and fit fields the global overlay and an item's own box
/// share. One place, so a change to a range cannot land on only one of them.
#[allow(clippy::too_many_arguments)]
fn clamp_overlay_style(
    fit: &mut String,
    fill: &mut f32,
    size: &mut f32,
    qr_size: &mut f32,
    padding: &mut f32,
    gap: &mut f32,
    icon_max: &mut f32,
    align: &mut String,
) {
    sanitize_fit(fit);
    sanitize_align(align);
    *fill = fill.clamp(10.0, 100.0);
    *size = size.clamp(0.5, 20.0);
    *qr_size = qr_size.clamp(4.0, 60.0);
    *padding = padding.clamp(0.0, 4.0);
    *gap = gap.clamp(0.0, 4.0);
    *icon_max = icon_max.clamp(0.5, 30.0);
}

impl Overlay {
    /// Clamp what would otherwise be visible nonsense on a screen nobody is
    /// standing in front of. Deliberately forgiving: out-of-range numbers are
    /// pulled into range rather than rejected, because an overlay that is a bit
    /// too big still beats a 400 the operator has to decode.
    pub fn sanitized(mut self) -> Self {
        // Folds a legacy corner into `region` (and the old background/opacity),
        // so it must run before `region` is read below.
        self.migrate_legacy_style();
        self.region = self.region.sanitized();
        sanitize_qr_source(&mut self.qr_source);
        clamp_overlay_style(
            &mut self.fit, &mut self.fill, &mut self.size, &mut self.qr_size,
            &mut self.padding, &mut self.gap, &mut self.icon_max, &mut self.align,
        );
        if !is_hex_colour(&self.background_color) {
            self.background_color = "#000000".to_string();
        }
        if !is_hex_colour(&self.color) {
            self.color = "#ffffff".to_string();
        }
        self.background_alpha = self.background_alpha.clamp(0.0, 1.0);
        // Not down to zero: invisible text is indistinguishable from a broken
        // overlay, and "no box" already has its own switch.
        self.color_alpha = self.color_alpha.clamp(0.1, 1.0);
        self.background_css = sanitize_css_value(&self.background_css);
        self.text = self.text.chars().take(500).collect();
        self.qr_text = self.qr_text.chars().take(500).collect();
        self.qr_label = self.qr_label.chars().take(100).collect();
        // Trim, drop blanks and duplicates, and cap both the count and each name:
        // the list is operator-typed and an empty one already means "all screens".
        let mut seen = std::collections::HashSet::new();
        self.screens = std::mem::take(&mut self.screens)
            .into_iter()
            .map(|s| s.trim().chars().take(64).collect::<String>())
            .filter(|s| !s.is_empty() && seen.insert(s.clone()))
            .take(64)
            .collect();
        self
    }

    /// Fold a stored `background`/`opacity` from before the split into the
    /// current fields, so nobody's configuration silently resets to the default.
    ///
    /// Only when the new fields are untouched: an operator who has since set a
    /// colour has made the newer decision.
    fn migrate_legacy_style(&mut self) {
        // The corner migration is independent of the background one below, whose
        // early return must not skip it: an old config that customised its box
        // colour still needs its corner folded into `region`.
        if let Some(corner) = self.position.take() {
            // Only when this config predates regions: a new one carries a real
            // `region` (and no `position`), so there is nothing to fold in.
            if self.region == OverlayRegion::default() && !corner.is_empty() {
                self.region = OverlayRegion::for_corner(&corner);
            }
        }
        self.margin = None;
        self.max_width = None;

        let legacy = self.background.take();
        let opacity = self.opacity.take();
        let defaults = Self::default();
        if self.background_color != defaults.background_color
            || (self.background_alpha - defaults.background_alpha).abs() > f32::EPSILON
            || !self.background_css.is_empty()
            || self.plain
        {
            return;
        }

        if let Some(raw) = legacy {
            let raw = raw.trim();
            if raw.eq_ignore_ascii_case("transparent") {
                self.plain = true;
            } else if let Some((hex, alpha)) = parse_colour(raw) {
                self.background_color = hex;
                self.background_alpha = alpha;
            } else if !raw.is_empty() {
                // Something exotic (a gradient, say): keep it as the escape hatch
                // rather than throwing away what was on screen.
                self.background_css = raw.to_string();
            }
        }
        if let Some(opacity) = opacity {
            // The old knob dimmed the whole box. The background alpha is the
            // closest single home for it, and the text stays readable.
            self.background_alpha = (self.background_alpha * opacity).clamp(0.0, 1.0);
        }
    }

    /// True when the overlay would draw nothing at all. An enabled overlay with
    /// no content is a switch that looks on and does nothing, which is worth
    /// telling the operator about rather than shipping to the display.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.image_asset_id.is_none()
            && !self.show_clock
            && !self.show_date
            && !self.draws_qr()
    }

    /// The cast source needs no text of its own, so "has a QR" is not the same
    /// question as "has qr_text".
    pub fn draws_qr(&self) -> bool {
        match self.qr_source.as_str() {
            "cast" => true,
            _ => !self.qr_text.trim().is_empty(),
        }
    }
}


/// Which settings the command line has pinned. Reported to the admin UI so a
/// locked control can be shown as locked instead of silently ignoring edits.
#[derive(Clone, Copy, Debug, Serialize, Default)]
pub struct Locks {
    pub cast_enabled: bool,
    pub guest_pages: bool,
    pub cast_auth: bool,
    pub cast_code: bool,
    pub basic_auth: bool,
    pub locale: bool,
}

impl Locks {
    pub fn from_args(args: &Args) -> Self {
        Self {
            // --disable-cast is a hard switch: it decides whether the listener
            // binds at all, so it cannot be undone from the UI either way.
            cast_enabled: args.disable_cast,
            guest_pages: args.guest_pages.is_some(),
            cast_auth: args.cast_auth.is_some(),
            cast_code: args.cast_code.is_some(),
            basic_auth: args.basic_auth_user.is_some(),
            locale: args.locale.is_some(),
        }
    }
}

/// `--guest-pages` wins over the stored value; absent both, off.
///
/// Off is the default because this decides whether strangers on the LAN may put
/// content on the venue's screen. The flag winning in *both* directions is the
/// same recovery path the other pinned settings have: a deployment can force it
/// off whatever the database says, and back on if somebody locked themselves out
/// of a screen they need.
fn resolve_guest_pages(flag: Option<&str>, stored: Option<bool>) -> bool {
    match flag {
        Some("on") => true,
        Some("off") => false,
        _ => stored.unwrap_or(false),
    }
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn unb64(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

pub fn hash_password(password: &str) -> String {
    let salt: [u8; 16] = rand::rng().random();
    let mut derived = [0u8; 32];
    pbkdf2::derive(
        PBKDF2_ALG,
        NonZeroU32::new(PBKDF2_ITERATIONS).expect("non-zero"),
        &salt,
        password.as_bytes(),
        &mut derived,
    );
    format!(
        "pbkdf2-sha256${}${}${}",
        PBKDF2_ITERATIONS,
        b64(&salt),
        b64(&derived)
    )
}

pub(crate) fn verify_hash(encoded: &str, password: &str) -> bool {
    let mut parts = encoded.split('$');
    if parts.next() != Some("pbkdf2-sha256") {
        return false;
    }
    let Some(iterations) = parts.next().and_then(|raw| raw.parse::<u32>().ok()) else {
        return false;
    };
    let (Some(salt), Some(expected)) = (
        parts.next().and_then(unb64),
        parts.next().and_then(unb64),
    ) else {
        return false;
    };
    let Some(iterations) = NonZeroU32::new(iterations) else {
        return false;
    };
    pbkdf2::verify(PBKDF2_ALG, iterations, &salt, password.as_bytes(), &expected).is_ok()
}

/// The locale the surrounding system is configured for, as a BCP-47 tag.
///
/// POSIX spells it `de_DE.UTF-8@euro` where `Intl` wants `de-DE`. `C` and `POSIX`
/// mean "no locale chosen", which is not worth passing on: the display browser's
/// own default is a better answer than forcing one.
pub fn system_locale() -> Option<String> {
    let raw = ["LC_ALL", "LC_TIME", "LANG"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())?;

    let tag = raw
        .split(['.', '@'])
        .next()
        .unwrap_or_default()
        .replace('_', "-");

    (!tag.is_empty() && tag != "C" && tag != "POSIX").then_some(tag)
}

/// Accepts a language tag and nothing that could pass for markup or a second
/// value: this string is handed to `Intl` inside the displayed page.
fn is_locale_tag(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 35
        && raw.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && raw.starts_with(|c: char| c.is_ascii_alphabetic())
}

pub fn parse_cast_auth(raw: &str) -> Option<CastAuth> {
    match raw {
        "none" => Some(CastAuth::None),
        "code" => Some(CastAuth::Code),
        "pairing" => Some(CastAuth::Pairing),
        _ => None,
    }
}

pub fn cast_auth_key(auth: CastAuth) -> &'static str {
    match auth {
        CastAuth::None => "none",
        CastAuth::Code => "code",
        CastAuth::Pairing => "pairing",
    }
}

pub fn parse_cast_qr_target(raw: &str) -> Option<CastQrTarget> {
    match raw {
        "screen" => Some(CastQrTarget::Screen),
        "chooser" => Some(CastQrTarget::Chooser),
        _ => None,
    }
}

pub fn cast_qr_target_key(target: CastQrTarget) -> &'static str {
    match target {
        CastQrTarget::Screen => "screen",
        CastQrTarget::Chooser => "chooser",
    }
}

/// Stored values, with anything given on the command line taking precedence.
pub async fn load(pool: &sqlx::SqlitePool, args: &Args) -> AppSettings {
    let stored_guest_pages = crate::db::load_setting(pool, KEY_GUEST_PAGES)
        .await
        .map(|raw| raw == "true");
    let stored_enabled = crate::db::load_setting(pool, KEY_CAST_ENABLED)
        .await
        .map(|raw| raw == "true")
        .unwrap_or(true);
    let stored_auth = crate::db::load_setting(pool, KEY_CAST_AUTH)
        .await
        .and_then(|raw| parse_cast_auth(&raw));
    let stored_code = crate::db::load_setting(pool, KEY_CAST_CODE).await;
    let stored_qr_target = crate::db::load_setting(pool, KEY_CAST_QR_TARGET)
        .await
        .and_then(|raw| parse_cast_qr_target(&raw));
    let stored_locale = crate::db::load_setting(pool, KEY_LOCALE).await;
    let stored_overlay = crate::db::load_setting(pool, KEY_OVERLAY)
        .await
        .and_then(|raw| serde_json::from_str::<Overlay>(&raw).ok())
        .unwrap_or_default()
        .sanitized();
    AppSettings {
        // --disable-cast forces off; otherwise the stored switch decides.
        cast_enabled: !args.disable_cast && stored_enabled,
        guest_pages_enabled: resolve_guest_pages(args.guest_pages.as_deref(), stored_guest_pages),
        cast_auth: args.cast_auth.or(stored_auth).unwrap_or(CastAuth::None),
        cast_code: args
            .cast_code
            .clone()
            .or(stored_code)
            .unwrap_or_default(),
        // No CLI flag: this is a UX choice, not a capability, so nothing ever
        // pins it -- only the stored value, or the default of one's own screen.
        cast_qr_target: stored_qr_target.unwrap_or_default(),
        overlay: stored_overlay,
        // Command line, then what the operator stored, then the system this runs
        // on. The last step is the point: a box already set up in German should
        // not have to be told a second time.
        locale: args
            .locale
            .clone()
            .filter(|tag| is_locale_tag(tag))
            .or_else(|| stored_locale.filter(|tag| is_locale_tag(tag)))
            .or_else(system_locale)
            .unwrap_or_default(),
    }
}

/// Write the editable settings back. Values pinned by the command line are
/// written too, so removing the flag later leaves the operator's intent intact.
pub async fn persist(pool: &sqlx::SqlitePool, settings: &AppSettings) {
    let rows = vec![
        (KEY_CAST_ENABLED, settings.cast_enabled.to_string()),
        (KEY_GUEST_PAGES, settings.guest_pages_enabled.to_string()),
        (KEY_CAST_AUTH, cast_auth_key(settings.cast_auth).to_string()),
        (KEY_CAST_CODE, settings.cast_code.clone()),
        (
            KEY_CAST_QR_TARGET,
            cast_qr_target_key(settings.cast_qr_target).to_string(),
        ),
        (KEY_LOCALE, settings.locale.clone()),
        (
            KEY_OVERLAY,
            serde_json::to_string(&settings.overlay).unwrap_or_default(),
        ),
    ];
    // Swallow-and-log, like every other write here: a failed settings write must
    // not take down the request, let alone the display.
    for (key, value) in rows {
        if let Err(e) = crate::db::save_setting(pool, key, &value).await {
            tracing::error!("Failed to persist {}: {}", key, e);
        }
    }
}

// -------------------------------------------------------------------- http

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

use crate::models::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/settings", get(read_settings).put(update_settings))
        .route("/api/overlay", get(read_overlay))
}

/// The overlay as the display runtime wants it: asset ids already resolved to
/// URLs, because the page has no way to look one up.
///
/// Includes the layer of the item *currently on screen*, so the admin preview
/// shows what is really out there rather than the global half of it.
pub async fn read_overlay(State(state): State<AppState>) -> impl IntoResponse {
    // The primary display's item, permanently: the overlay configuration is
    // global, so the only per-display things in this payload are which item the
    // layer belongs to and whether that screen is casting. Answering for the
    // first screen is the compromise -- refusing an unscoped request the way the
    // display-owned paths do would take the preview away from every multi-screen
    // deployment to tell it something that is nearly the same on all of them.
    let display = state.primary();
    let current = *display.current_item_id.lock().await;
    let item = match current {
        Some(id) => crate::db::load_item_overlay(&state.pool, id).await,
        None => None,
    };
    Json(overlay_payload(&state, &display, item.as_ref()).await)
}

/// The layers handed to `__ov.apply()`, on the display and in the preview.
///
/// Built in one place so the operator's preview and the screen cannot disagree:
/// two renderings of the same settings that drift apart would send someone
/// hunting a display bug that is really a UI bug.
///
/// The global overlay comes first and the item's second, which is also the order
/// they stack in when both want the same corner -- and the reason the global one
/// decides that box's style.
pub async fn overlay_payload(
    state: &AppState,
    display: &crate::models::Display,
    item: Option<&ItemOverlay>,
) -> serde_json::Value {
    // One acquisition for all three: the cast switch decides whether a cast QR is
    // drawn at all, and taking the lock more than once in a single build invites a
    // reader to wonder whether the parts can disagree.
    let (overlay, cast_enabled, cast_qr_target, locale) = {
        let settings = state.settings.read().await;
        (
            settings.overlay.clone(),
            settings.cast_enabled,
            settings.cast_qr_target,
            settings.locale.clone(),
        )
    };
    // `is_active` rather than "a sender is connected": during the grace period
    // after a sender's socket drops the cast page is still on screen, and an
    // overlay blinking back for those five seconds would look like a fault.
    // This screen's session, not the controller's: `hide_during_cast` and the
    // cast QR are about what is on *this* panel, so a cast on the screen next
    // door must not blank the notice here or drop the code that would let
    // somebody cast to this one.
    let casting = display.cast.lock().await.is_active();
    let mut layers: Vec<serde_json::Value> = Vec::new();

    if casting && overlay.hide_during_cast {
        return json!({ "locale": "de-DE", "layers": layers });
    }

    // What a QR layer resolves to, for the global overlay and an item alike:
    // `cast` becomes the screen-share URL (nothing while casting is off or a cast
    // is already running -- advertising a slot that is taken or refused is worse
    // than silence), `text` is used verbatim. One closure, so the two cannot drift.
    let resolve_qr = |source: &str, text: &str| -> String {
        match source {
            "cast" if cast_enabled && !casting => match cast_qr_target {
                CastQrTarget::Screen => crate::cast::sender_url(state, Some(display)),
                CastQrTarget::Chooser => crate::cast::sender_url(state, None),
            },
            "cast" => String::new(),
            _ => text.to_string(),
        }
    };

    // Whether an item actually draws something *given the current cast state*: a
    // cast-sourced QR resolves to nothing while casting is off, so an item whose
    // only content is that QR draws nothing now. `draws()` cannot see that -- it is
    // the static "would draw if casting were on" test -- so gating an override on it
    // would suppress the global overlay for an item that then renders nothing,
    // blanking the house message on a screen nobody is standing in front of.
    let draws_now = |item: &ItemOverlay| -> bool {
        item.enabled
            && (!item.text.trim().is_empty()
                || item.image_asset_id.is_some()
                || item.show_clock
                || item.show_date
                || !resolve_qr(&item.qr_source, &item.qr_text).trim().is_empty())
    };

    // Which box the item recolours, and to what. Resolved before the layers are
    // built so the global layer can be stamped on its way out: `overlay.js`
    // styles a box from its *first* layer, so handing it a first layer that
    // already carries the effective colour keeps style resolution in one place.
    // An item that draws nothing has no box of its own, so the corner it names
    // says nothing and it recolours the global one -- the alternative is a
    // stored setting that silently does nothing.
    let recolour = item.filter(|item| item.recolours()).map(|item| {
        // An item that draws nothing has no box of its own, so it recolours the
        // global one -- the region it might carry says nothing then.
        let target = if draws_now(item) { item.region } else { None }.unwrap_or(overlay.region);
        (target, item.color.clone())
    });

    // The global overlay is the venue's, but an operator can pin it to some
    // screens: an empty list is every screen (the default), a non-empty one only
    // the named displays. An item's own overlay is not scoped here -- it already
    // shows only where its playlist item plays.
    let on_this_screen = overlay.screens.is_empty() || overlay.screens.contains(&display.name);

    // An item may replace the global overlay instead of drawing beside it. Only a
    // drawing item can -- an item with nothing to show has nothing to replace it
    // with, so it would just blank the house message.
    let overrides_global = item.is_some_and(|item| draws_now(item) && item.override_global);

    if overlay.enabled && !overlay.is_empty() && on_this_screen && !overrides_global {
        let mut layer = serde_json::to_value(&overlay).unwrap_or_else(|_| json!({}));
        if let Some(object) = layer.as_object_mut() {
            object.insert(
                "image_data".to_string(),
                json!(image_data_uri(state, overlay.image_asset_id).await),
            );
            let qr_target = resolve_qr(&overlay.qr_source, &overlay.qr_text);
            object.insert("qr_modules".to_string(), json!(qr_modules(&qr_target)));
            if let Some((target, color)) = recolour.as_ref() {
                if *target == overlay.region {
                    object.insert("color".to_string(), json!(color));
                }
            }
        }
        layers.push(layer);
    }

    if let Some(item) = item.filter(|&item| draws_now(item)) {
        // An item that names no region joins the global overlay's box, which is
        // the arrangement that needs no thought from whoever fills in the card.
        let region = item.region.unwrap_or(overlay.region);
        layers.push(json!({
            "region": region,
            "text": item.text,
            "image_data": image_data_uri(state, item.image_asset_id).await,
            // Clock, date and QR resolve exactly as the global overlay's, so an
            // item can stand in for it fully when it replaces it.
            "show_clock": item.show_clock,
            "show_seconds": item.show_seconds,
            "show_date": item.show_date,
            "qr_modules": qr_modules(&resolve_qr(&item.qr_source, &item.qr_text)),
            "qr_label": item.qr_label,
            // Sizing and fit are the item's own, so an item that sets a different
            // size or an auto-fit box gets it. They matter only when this is the
            // box's first layer -- its own region, or an override; in a shared box
            // the global layer is first and decides the style.
            // `None` inherits the global's size, the way an item layer did before
            // items carried their own -- so an upgrade does not resize an old box.
            "size": item.size.unwrap_or(overlay.size),
            "qr_size": item.qr_size.unwrap_or(overlay.qr_size),
            "fit": item.fit,
            "fill": item.fill,
            "padding": item.padding,
            "gap": item.gap,
            "icon_max": item.icon_max,
            "align": item.align,
            // The box background stays the global overlay's, so the house box keeps
            // one look even when an item sets its own size.
            "background_color": overlay.background_color,
            "background_alpha": overlay.background_alpha,
            "plain": overlay.plain,
            "background_css": overlay.background_css,
            // The item's own colour when it set one, the global one otherwise.
            // Only the hue is negotiable: the global opacity still applies, so
            // an operator cannot make an item's text quietly disappear.
            "color": if item.recolours() { item.color.clone() } else { overlay.color.clone() },
            "color_alpha": overlay.color_alpha,
        }));
    }

    json!({
        // Nothing in here is a URL, and that is the point: the overlay's DOM lives
        // in the displayed page's document, where Chromium's Local Network Access
        // refuses any request to 127.0.0.1 -- both `fetch` and `<img>` -- without a
        // permission click that a kiosk has nobody to make.
        // Empty is meaningful: `Intl` then falls back to the display browser's own
        // locale, which follows from --browser-language.
        "locale": locale,
        "layers": layers,
    })
}

/// Is this asset usable as an overlay image?
///
/// A dangling id would render as a broken image on a screen nobody is standing in
/// front of, and an image too large to inline would silently not draw -- both are
/// worth saying at the moment somebody picks it.
pub async fn check_overlay_image(state: &AppState, asset_id: i64) -> Result<(), String> {
    let row = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT local_path, mimetype FROM assets WHERE id = ?",
    )
    .bind(asset_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| {
        tracing::error!("Failed to check overlay asset {}: {}", asset_id, e);
        "Das Bild konnte nicht geprüft werden.".to_string()
    })?
    .ok_or_else(|| "Das gewählte Bild gibt es nicht.".to_string())?;

    let (local_path, mimetype) = row;
    if !mimetype.unwrap_or_default().starts_with("image/") {
        return Err("Das gewählte Asset ist kein Bild.".to_string());
    }

    let path = state.args.assets_dir.join(&local_path);
    let size = tokio::fs::metadata(&path)
        .await
        .map(|meta| meta.len() as usize)
        .map_err(|_| "Die Bilddatei fehlt auf der Platte.".to_string())?;
    if size > OVERLAY_IMAGE_MAX_BYTES {
        return Err(format!(
            "Das Bild ist zu groß für ein Overlay ({} KB, erlaubt sind {} KB).",
            size / 1024,
            OVERLAY_IMAGE_MAX_BYTES / 1024
        ));
    }
    Ok(())
}

fn qr_modules(text: &str) -> Option<Vec<String>> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    crate::cast::qr_matrix(text)
}

/// The image inlined as a `data:` URI.
///
/// An `<img>` is the one thing the overlay cannot draw itself, so this is the
/// only way to get a logo onto a foreign page without a request. A strict
/// `img-src` CSP still refuses it -- best effort, like the injection itself.
async fn image_data_uri(state: &AppState, asset_id: Option<i64>) -> Option<String> {
    let id = asset_id?;
    let row = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT local_path, mimetype FROM assets WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    .unwrap_or_else(|e| {
        tracing::error!("Failed to resolve overlay asset {}: {}", id, e);
        None
    })?;

    let (local_path, mimetype) = row;
    let path = state.args.assets_dir.join(&local_path);
    let bytes = tokio::fs::read(&path).await.ok().or_else(|| {
        tracing::error!("Overlay image {} is missing on disk", path.display());
        None
    })?;
    if bytes.len() > OVERLAY_IMAGE_MAX_BYTES {
        // Every apply carries this string over CDP, and the display re-applies on
        // every item. Refusing here matches the `413` the API answers when the
        // image is picked, so the two cannot disagree.
        tracing::error!(
            "Overlay image {} is {} bytes, over the {} limit -- not drawing it",
            path.display(),
            bytes.len(),
            OVERLAY_IMAGE_MAX_BYTES
        );
        return None;
    }

    let mime = mimetype.unwrap_or_else(|| "application/octet-stream".to_string());
    Some(format!(
        "data:{};base64,{}",
        mime,
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

#[derive(Serialize)]
struct SettingsResponse {
    cast_enabled: bool,
    guest_pages_enabled: bool,
    cast_auth: &'static str,
    cast_code: String,
    cast_qr_target: &'static str,
    overlay: Overlay,
    locale: String,
    /// What the surrounding system reports, so the admin page can offer it.
    system_locale: Option<String>,
    locks: Locks,
}

pub async fn read_settings(State(state): State<AppState>) -> impl IntoResponse {
    let settings = state.settings.read().await;
    // The password, hashed or not, is never sent back.
    Json(SettingsResponse {
        cast_enabled: settings.cast_enabled,
        guest_pages_enabled: settings.guest_pages_enabled,
        cast_auth: cast_auth_key(settings.cast_auth),
        cast_code: settings.cast_code.clone(),
        cast_qr_target: cast_qr_target_key(settings.cast_qr_target),
        overlay: settings.overlay.clone(),
        locale: settings.locale.clone(),
        system_locale: system_locale(),
        locks: state.locks,
    })
}

/// `deny_unknown_fields`: the credential fields this used to take moved to
/// accounts, and a script still sending them must be told rather than answered
/// `200` for a change that no longer happens here.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    cast_enabled: Option<bool>,
    guest_pages_enabled: Option<bool>,
    cast_auth: Option<String>,
    cast_code: Option<String>,
    cast_qr_target: Option<String>,
    overlay: Option<Overlay>,
    locale: Option<String>,
}

pub async fn update_settings(
    State(state): State<AppState>,
    Json(payload): Json<UpdateRequest>,
) -> Response {
    let bad = |message: String| {
        (StatusCode::BAD_REQUEST, Json(json!({ "error": message }))).into_response()
    };
    let locked = |flag: &str| {
        (
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("Per Kommandozeile festgelegt ({}) und hier nicht änderbar.", flag)
            })),
        )
            .into_response()
    };

    let mut next = state.settings.read().await.clone();

    if let Some(enabled) = payload.cast_enabled {
        if enabled != next.cast_enabled {
            if state.locks.cast_enabled {
                return locked("--disable-cast");
            }
            next.cast_enabled = enabled;
        }
    }

    if let Some(enabled) = payload.guest_pages_enabled {
        // The inequality guard is load-bearing, not decoration: without it,
        // saving the settings form while the flag is set would 409 even when
        // this value did not change, so nothing else on the page could be edited.
        if enabled != next.guest_pages_enabled {
            if state.locks.guest_pages {
                return locked("--guest-pages");
            }
            next.guest_pages_enabled = enabled;
        }
    }

    if let Some(auth) = payload.cast_auth {
        match parse_cast_auth(&auth) {
            Some(parsed) => {
                if parsed != next.cast_auth {
                    if state.locks.cast_auth {
                        return locked("--cast-auth");
                    }
                    next.cast_auth = parsed;
                }
            }
            None => return bad("Unbekannter Auth-Modus.".to_string()),
        }
    }

    if let Some(code) = payload.cast_code {
        // Laxer than the generated-code alphabet on purpose: a pairing code is
        // read off a screen where I/O/0/1 are easy to confuse, but an operator
        // types their own from a label and would be annoyed to be told "1234"
        // is invalid. The sender page filters input to the same set.
        let code = code.trim().to_uppercase();
        if !code.is_empty()
            && (code.chars().count() != 4
                || !code.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
        {
            return bad("Der Code muss aus genau 4 Buchstaben oder Ziffern bestehen.".to_string());
        }
        if code != next.cast_code {
            if state.locks.cast_code {
                return locked("--cast-code");
            }
            next.cast_code = code;
        }
    }

    if let Some(locale) = payload.locale {
        let locale = locale.trim().to_string();
        if !locale.is_empty() && !is_locale_tag(&locale) {
            return bad("Ungültiges Sprachkennzeichen, erwartet wird z. B. de-DE.".to_string());
        }
        if locale != next.locale {
            if state.locks.locale {
                return locked("--locale");
            }
            next.locale = locale;
        }
    }

    if let Some(target) = payload.cast_qr_target {
        match parse_cast_qr_target(&target) {
            // No lock: unlike --disable-cast, --cast-auth and --cast-code, this
            // one has no CLI flag. It is a UX choice, not a capability, so
            // nothing on the command line ever pins it.
            Some(parsed) => next.cast_qr_target = parsed,
            None => return bad("Unbekanntes Ziel für den QR-Code.".to_string()),
        }
    }

    if next.cast_auth == crate::models::CastAuth::Code && next.cast_code.is_empty() {
        return bad("Für den Code-Modus muss ein Code gesetzt sein.".to_string());
    }

    let mut overlay_changed = false;
    if let Some(overlay) = payload.overlay {
        let overlay = overlay.sanitized();
        if overlay.enabled && overlay.is_empty() {
            return bad("Das Overlay ist eingeschaltet, zeigt aber nichts an.".to_string());
        }
        if let Some(id) = overlay.image_asset_id {
            if let Err(message) = check_overlay_image(&state, id).await {
                return bad(message);
            }
        }
        overlay_changed = serde_json::to_string(&overlay).ok()
            != serde_json::to_string(&next.overlay).ok();
        next.overlay = overlay;
    }

    let cast_turned_off = {
        let mut settings = state.settings.write().await;
        let was_enabled = settings.cast_enabled;
        *settings = next.clone();
        was_enabled && !next.cast_enabled
    };

    persist(&state.pool, &next).await;

    // Every display, not just one: the overlay configuration is global -- a
    // notice put up for the building is not put up for one panel.
    //
    // notify_one(), never notify_waiters(): the loop is only parked on this for
    // part of its cycle, and a dropped notification here means an overlay edit
    // that silently never reaches the screen. `notify_overlay_changed` is what
    // keeps that rule in one place.
    if overlay_changed {
        state.notify_overlay_changed();
    }

    // Turning casting off has to interrupt whatever is running, or the switch
    // would only apply to the next person.
    if cast_turned_off {
        tracing::info!("Cast: disabled by the operator, ending any running session");
        // Every screen: the switch is the venue's, so a session on any panel
        // has to stop. With one display this is exactly what it was.
        for display in state.displays.iter() {
            crate::cast::end_session(&state, display, "disabled").await;
        }
    }

    read_settings(State(state)).await.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_is_pulled_inside_the_grid() {
        let r = OverlayRegion { x: 20, y: 20, w: 10, h: 10 }.sanitized();
        assert!(r.x + r.w <= 24 && r.y + r.h <= 24 && r.w >= 1 && r.h >= 1);
        let z = OverlayRegion { x: 0, y: 0, w: 0, h: 0 }.sanitized();
        assert!(z.w >= 1 && z.h >= 1);
    }

    #[test]
    fn a_legacy_corner_migrates_to_its_preset_region() {
        let mut o = Overlay {
            position: Some("top-left".to_string()),
            margin: Some(5.0),
            max_width: Some(50.0),
            ..Overlay::default()
        };
        o.migrate_legacy_style();
        assert_eq!(o.region, OverlayRegion { x: 0, y: 0, w: 6, h: 4 });
        assert!(o.position.is_none() && o.margin.is_none() && o.max_width.is_none());
        // An unknown corner lands on the default (bottom-right) region.
        let mut u = Overlay { position: Some("nowhere".to_string()), ..Overlay::default() };
        u.migrate_legacy_style();
        assert_eq!(u.region, OverlayRegion { x: 18, y: 20, w: 6, h: 4 });
    }

    #[test]
    fn an_item_corner_migrates_and_empty_stays_global() {
        let a = ItemOverlay { position: Some("bottom-left".to_string()), ..ItemOverlay::default() }.sanitized();
        assert_eq!(a.region, Some(OverlayRegion { x: 0, y: 20, w: 6, h: 4 }));
        let b = ItemOverlay { position: Some(String::new()), ..ItemOverlay::default() }.sanitized();
        assert!(b.region.is_none());
    }

    #[test]
    fn overlay_style_and_screens_are_clamped() {
        let o = Overlay {
            fit: "sideways".to_string(),
            align: "diagonal".to_string(),
            qr_source: "smoke".to_string(),
            fill: 500.0,
            size: 0.0,
            qr_size: 1.0,
            padding: 99.0,
            gap: -3.0,
            icon_max: 0.0,
            screens: vec![
                "  left  ".to_string(),
                "left".to_string(),
                "".to_string(),
                "   ".to_string(),
                "right".to_string(),
            ],
            ..Overlay::default()
        }
        .sanitized();
        assert_eq!(o.fit, "manual");
        assert_eq!(o.align, "center");
        assert_eq!(o.qr_source, "text");
        assert_eq!(o.fill, 100.0);
        assert_eq!(o.size, 0.5);
        assert_eq!(o.qr_size, 4.0);
        assert_eq!(o.padding, 4.0);
        assert_eq!(o.gap, 0.0);
        assert_eq!(o.icon_max, 0.5);
        // Trimmed, de-duplicated, blanks dropped.
        assert_eq!(o.screens, vec!["left".to_string(), "right".to_string()]);
    }

    #[test]
    fn an_item_with_only_a_clock_is_not_empty() {
        let clock = ItemOverlay { enabled: true, show_clock: true, ..ItemOverlay::default() };
        assert!(!clock.is_empty() && clock.draws());
        let cast_qr = ItemOverlay { qr_source: "cast".to_string(), ..ItemOverlay::default() };
        assert!(cast_qr.draws_qr() && !cast_qr.is_empty());
        let blank = ItemOverlay::default();
        assert!(blank.is_empty() && !blank.draws());
    }

    #[test]
    fn an_item_overlay_style_is_clamped_like_the_global_one() {
        let i = ItemOverlay {
            fit: "nope".to_string(),
            align: "upwards".to_string(),
            qr_source: "???".to_string(),
            fill: 0.0,
            size: Some(100.0),
            icon_max: 999.0,
            ..ItemOverlay::default()
        }
        .sanitized();
        assert_eq!(i.fit, "manual");
        assert_eq!(i.align, "center");
        assert_eq!(i.qr_source, "text");
        assert_eq!(i.fill, 10.0);
        assert_eq!(i.size, Some(20.0));
        assert_eq!(i.icon_max, 30.0);
    }

    #[test]
    fn an_item_without_a_size_keeps_inheriting_the_global_one() {
        // A pre-feature item overlay has no size/qr_size key -> `None`, which must
        // survive sanitising so the payload can fall back to the global's size
        // rather than resizing the box to the default after an upgrade.
        let i = ItemOverlay { ..ItemOverlay::default() }.sanitized();
        assert_eq!(i.size, None);
        assert_eq!(i.qr_size, None);
        // And an item that deserialises without the keys defaults to inherit, too.
        let from_json: ItemOverlay = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert_eq!(from_json.size, None);
        assert_eq!(from_json.qr_size, None);
    }

    #[test]
    fn guest_pages_default_off_and_the_flag_pins_it() {
        // Off until somebody says otherwise: this decides whether strangers can
        // put content on the venue's screen.
        assert!(!resolve_guest_pages(None, None));
        assert!(!resolve_guest_pages(None, Some(false)));
        assert!(resolve_guest_pages(None, Some(true)));
        // A flag that was actually passed wins over the stored value, in both
        // directions -- that is the recovery path, not just deference.
        assert!(resolve_guest_pages(Some("on"), Some(false)));
        assert!(!resolve_guest_pages(Some("off"), Some(true)));
        assert!(resolve_guest_pages(Some("on"), None));
    }
}
