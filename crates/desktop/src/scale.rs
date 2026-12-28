//! The screen's own pixels at fractional scales (Linux).
//!
//! GTK 3 only knows whole scales. On Wayland at 1.25 KWin tells it 2 and shrinks what it draws, so
//! every pixel of the window is resampled and text and lines are blurred. KWin can instead give X11
//! windows the screen's own pixels and leave the scaling to them ("Legacy applications: apply scaling
//! themselves", which is `[Xwayland] Scale` in kwinrc). At such a fractional scale the window goes
//! through Xwayland: GTK keeps its whole scale and the page is zoomed by the rest, so WebKit draws every
//! pixel itself and `devicePixelRatio` says the truth. Whole scales and other desktops stay on Wayland,
//! where GTK draws exactly already.
//!
//! WebKitGTK zooms every page by `gtk-xft-dpi` / 96 by itself, and KWin sets Xft's DPI to 96 × its scale
//! for Xwayland. So the zoom given to WebKit is only what is missing after that ([`webkit_zoom`]); zooming
//! by the whole scale on top made the window 1.25² = 1.56 times as big and the buttons blurred.

use std::sync::atomic::{AtomicU64, Ordering};

/// The zoom the page ends up with, WebKit's own included (an `f64`), for whoever draws pixels for it:
/// [`crate::titlebar`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
static ZOOM: AtomicU64 = AtomicU64::new(0x3FF0_0000_0000_0000); // 1.0

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn zoom() -> f64 {
    f64::from_bits(ZOOM.load(Ordering::Relaxed))
}

/// `Scale` of `[Xwayland]` in a kwinrc. KConfig may mark a key `Scale[$i]` (immutable).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn xwayland_scale(kwinrc: &str) -> Option<f64> {
    let mut inside = false;
    for line in kwinrc.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Xwayland]";
        } else if inside
            && let Some((key, value)) = line.split_once('=')
            && key.split('[').next().map(str::trim) == Some("Scale")
        {
            return value.trim().parse().ok().filter(|s: &f64| *s >= 1.0);
        }
    }
    None
}

/// What to pass to WebKit for a page `zoom` when it already zooms by `dpi` (in 1024ths, as GTK has it;
/// 0 or less: unset, 96).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn webkit_zoom(zoom: f64, dpi: i32) -> f64 {
    let own = if dpi > 0 {
        f64::from(dpi) / 1024.0 / 96.0
    } else {
        1.0
    };
    zoom / own
}

#[cfg(target_os = "linux")]
pub use linux::{before_gtk, follow, start, webkit_zoom_for};

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::atomic::Ordering;

    use gtk::{gdk, gio, glib, prelude::*};
    use tauri::{LogicalSize, WebviewWindow};

    use super::{ZOOM, webkit_zoom, xwayland_scale};

    fn set(var: &str) -> bool {
        std::env::var_os(var).is_some_and(|v| !v.is_empty())
    }

    fn kwin_scale() -> Option<f64> {
        let kde = std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("KDE")));
        if !kde || !set("WAYLAND_DISPLAY") {
            return None;
        }
        let text = std::fs::read_to_string(glib::user_config_dir().join("kwinrc")).ok()?;
        xwayland_scale(&text)
    }

    /// Before GTK opens its display. Only the GDK backend is chosen, nothing is put in the environment
    /// of the terminals and agents the app starts.
    pub fn before_gtk() {
        if set("GDK_BACKEND") || !set("DISPLAY") {
            return; // The user's choice, or no Xwayland.
        }
        if let Some(scale) = kwin_scale()
            && scale.fract() != 0.0
        {
            gdk::set_allowed_backends("x11");
            tracing::info!("scale {scale}: drawing through Xwayland for native pixels");
        }
    }

    fn x11() -> bool {
        gdk::Display::default().is_some_and(|d| d.backend().is_x11())
    }

    fn xft_dpi() -> i32 {
        gtk::Settings::default().map_or(0, |s| s.gtk_xft_dpi())
    }

    /// WebKit zoom factor for a user zoom multiplier (`1.0` = Actual Size), accounting for both
    /// Xwayland fractional scaling and WebKitGTK's built-in `gtk-xft-dpi` scaling.
    pub fn webkit_zoom_for(user_zoom: f64) -> f64 {
        if x11() {
            webkit_zoom(user_zoom * super::zoom(), xft_dpi())
        } else {
            user_zoom
        }
    }

    /// The zoom the page needs on top of GTK's own scale: anything but 1 only on Xwayland under KWin.
    fn wanted(gtk_scale: i32) -> f64 {
        match kwin_scale() {
            Some(scale) if x11() => scale / f64::from(gtk_scale.max(1)),
            _ => 1.0,
        }
    }

    /// The zoom for the window that is about to be made, from the scale GTK uses for every X11 window.
    pub fn start() -> f64 {
        let gtk_scale = gdk::Display::default()
            .and_then(|d| d.monitor(0))
            .map_or(1, |m| m.scale_factor());
        let zoom = wanted(gtk_scale);
        ZOOM.store(zoom.to_bits(), Ordering::Relaxed);
        zoom
    }

    /// Zooms the page, and again whenever the scale changes (kwinrc, or GTK's whole scale).
    pub fn follow(window: WebviewWindow, min: (f64, f64)) {
        if !x11() {
            return; // Wayland: GTK's whole scale is all there is.
        }
        let gtk_window = match window.gtk_window() {
            Ok(w) => w,
            Err(e) => return tracing::warn!("cannot follow the scale: {e}"),
        };
        let apply = std::rc::Rc::new(move |gtk_scale: i32| {
            let zoom = wanted(gtk_scale);
            let was = super::zoom();
            ZOOM.store(zoom.to_bits(), Ordering::Relaxed);
            if let Err(e) = window.set_zoom(webkit_zoom(zoom, xft_dpi())) {
                tracing::warn!("cannot zoom the page: {e}");
            }
            if zoom != was {
                let _ = window.set_min_size(Some(LogicalSize::new(min.0 * zoom, min.1 * zoom)));
                // titlebar.rs draws the window buttons for this zoom.
                let _ = window.eval("dispatchEvent(new Event('window-buttons'))");
            }
        });
        apply(gtk_window.scale_factor());
        let on_scale = apply.clone();
        gtk_window.connect_scale_factor_notify(move |w| on_scale(w.scale_factor()));
        if let Some(settings) = gtk::Settings::default() {
            let (on_dpi, w) = (apply.clone(), gtk_window.clone());
            settings.connect_gtk_xft_dpi_notify(move |_| on_dpi(w.scale_factor()));
        }
        let path = glib::user_config_dir().join("kwinrc");
        match gio::File::for_path(&path)
            .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(monitor) => {
                let w = gtk_window.clone();
                monitor.connect_changed(move |_, _, _, _| apply(w.scale_factor()));
                // Watches for as long as the app runs.
                std::mem::forget(monitor);
            }
            Err(e) => tracing::warn!("cannot watch kwinrc: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{webkit_zoom, xwayland_scale};

    #[test]
    fn webkit_zooms_by_xft_dpi_itself() {
        // KWin at 1.25: Xft DPI 120, WebKit already zooms 1.25.
        assert_eq!(webkit_zoom(1.25, 120 * 1024), 1.0);
        assert_eq!(webkit_zoom(1.5, 96 * 1024), 1.5);
        assert_eq!(webkit_zoom(1.25, -1), 1.25);
    }

    #[test]
    fn kwinrc() {
        let rc =
            "[Plugins]\nScale=3\n\n[Xwayland]\nScale=1.25\n\n[org.kde.kdecoration2]\nlibrary=x\n";
        assert_eq!(xwayland_scale(rc), Some(1.25));
        assert_eq!(xwayland_scale("[Xwayland]\nScale[$i]=1.5\n"), Some(1.5));
        assert_eq!(
            xwayland_scale("[Xwayland]\nXwaylandEavesdrops=None\n"),
            None
        );
        assert_eq!(xwayland_scale("[Plugins]\nScale=2\n"), None);
        assert_eq!(xwayland_scale("[Xwayland]\nScale=nonsense\n"), None);
    }
}
