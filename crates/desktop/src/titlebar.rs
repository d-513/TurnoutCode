//! Window buttons for our own title bar that look and sit like the ones of the user's desktop.
//!
//! macOS puts its traffic lights over the bar by itself (`titleBarStyle: Overlay`). Linux has nothing
//! like that for a window without decorations, so the buttons are drawn here by GTK with the user's
//! theme and handed to the UI as images; which ones there are, their order and their side come from
//! the desktop's `gtk-decoration-layout`. On Wayland GTK has to be told about the desktop's choices
//! first: [`follow_desktop`].

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Close,
    Minimize,
    Maximize,
}

/// PNG data URIs, with one image pixel for each pixel of the screen: [`WindowButton`]'s size times
/// GTK's scale times the page's zoom ([`crate::scale`]).
#[derive(Serialize)]
pub struct Look {
    normal: String,
    hover: String,
    pressed: String,
    /// The window is not the active one.
    unfocused: String,
}

#[derive(Serialize)]
pub struct WindowButton {
    action: Action,
    width: i32,
    height: i32,
    /// `None`: the theme draws nothing, so the UI uses its own glyph.
    look: Option<Look>,
    /// Instead of `look` while the window is maximized.
    restore: Option<Look>,
}

#[derive(Serialize)]
pub struct WindowButtons {
    left: Vec<WindowButton>,
    right: Vec<WindowButton>,
}

/// The buttons as they look now; from the first call on the page gets a `window-buttons` event
/// whenever that changes. Runs on the main thread (not `async`), as GTK requires.
#[tauri::command]
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub fn window_buttons(window: tauri::WebviewWindow) -> Result<WindowButtons, String> {
    #[cfg(target_os = "linux")]
    return linux::window_buttons(window);
    #[cfg(not(target_os = "linux"))]
    Err("this system draws its own window buttons".into())
}

/// `close,minimize:menu` → what is on the left and on the right. Other names (`menu`, `icon`) are
/// for things we don't have.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_layout(layout: &str) -> (Vec<Action>, Vec<Action>) {
    let side = |s: &str| {
        s.split(',')
            .filter_map(|name| match name.trim() {
                "close" => Some(Action::Close),
                "minimize" => Some(Action::Minimize),
                "maximize" => Some(Action::Maximize),
                _ => None,
            })
            .collect()
    };
    let (left, right) = layout.split_once(':').unwrap_or((layout, ""));
    (side(left), side(right))
}

#[cfg(target_os = "linux")]
pub use linux::follow_desktop;

#[cfg(target_os = "linux")]
mod linux {
    use gtk::{cairo, gdk, gio, glib, prelude::*};

    use super::{Action, Look, WindowButton, WindowButtons, parse_layout};

    /// GTK setting, and where GNOME keeps the same thing.
    const THEME_SETTINGS: [(&str, &str, &str); 3] = [
        (
            "gtk-decoration-layout",
            "org.gnome.desktop.wm.preferences",
            "button-layout",
        ),
        ("gtk-theme-name", "org.gnome.desktop.interface", "gtk-theme"),
        (
            "gtk-icon-theme-name",
            "org.gnome.desktop.interface",
            "icon-theme",
        ),
    ];

    const PREFER_DARK: &str = "gtk-application-prefer-dark-theme";

    /// On Wayland GTK takes its theme from GNOME's settings, defaults included, and those defaults
    /// beat `gtk-3.0/settings.ini`, which is where KDE and others write the user's choice. So use
    /// the file for everything nobody has set in GNOME's settings, now and whenever it changes.
    pub fn follow_desktop() {
        if !gdk::Display::default().is_some_and(|d| d.backend().is_wayland()) {
            return;
        }
        let path = glib::user_config_dir().join("gtk-3.0/settings.ini");
        apply(&path);
        match gio::File::for_path(&path)
            .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(monitor) => {
                monitor.connect_changed(move |_, _, _, _| apply(&path));
                // Watches for as long as the app runs.
                std::mem::forget(monitor);
            }
            Err(e) => tracing::warn!("cannot watch the GTK settings: {e}"),
        }
    }

    fn apply(path: &std::path::Path) {
        let file = glib::KeyFile::new();
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        if file.load_from_file(path, glib::KeyFileFlags::NONE).is_err() {
            return; // No such file: GNOME's settings are all there is.
        }
        for (name, schema, key) in THEME_SETTINGS {
            if let Ok(value) = file.string("Settings", name)
                && !set_in_gnome(schema, key)
                && settings.property::<Option<String>>(name).as_deref() != Some(value.as_str())
            {
                settings.set_property(name, value.as_str());
            }
        }
        if let Ok(dark) = file.boolean("Settings", PREFER_DARK)
            && settings.is_gtk_application_prefer_dark_theme() != dark
        {
            settings.set_gtk_application_prefer_dark_theme(dark);
        }
    }

    fn set_in_gnome(schema: &str, key: &str) -> bool {
        // `Settings::new` aborts if the schema isn't installed.
        gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(schema, true))
            .is_some_and(|_| gio::Settings::new(schema).user_value(key).is_some())
    }

    pub fn window_buttons(window: tauri::WebviewWindow) -> Result<WindowButtons, String> {
        static WATCHED: std::sync::Once = std::sync::Once::new();
        let app = window.gtk_window().map_err(|e| e.to_string())?;
        WATCHED.call_once(|| watch(&app, window));
        buttons(&app)
    }

    /// Tells the page, whichever one `window` shows by then, when its buttons have to be drawn again.
    fn watch(app: &gtk::ApplicationWindow, window: tauri::WebviewWindow) {
        let changed = std::rc::Rc::new(move || {
            if let Err(e) = window.eval("dispatchEvent(new Event('window-buttons'))") {
                tracing::warn!("cannot update the window buttons: {e}");
            }
        });
        let notify = changed.clone();
        app.connect_scale_factor_notify(move |_| notify());
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        let names = THEME_SETTINGS.map(|(name, _, _)| name);
        for name in names.into_iter().chain([PREFER_DARK]) {
            let notify = changed.clone();
            settings.connect_notify_local(Some(name), move |_, _| notify());
        }
    }

    fn buttons(app: &impl IsA<gtk::Widget>) -> Result<WindowButtons, String> {
        let app = app.window().ok_or("the window is not there yet")?;
        let layout = gtk::Settings::default()
            .and_then(|s| s.gtk_decoration_layout())
            .ok_or("GTK has no settings")?;
        let (left, right) = parse_layout(&layout);
        let draw = |side: Vec<Action>| {
            side.into_iter()
                .map(|action| button(&app, action))
                .collect::<Result<_, _>>()
        };
        Ok(WindowButtons {
            left: draw(left)?,
            right: draw(right)?,
        })
    }

    fn button(app: &gdk::Window, action: Action) -> Result<WindowButton, String> {
        let (class, icon) = match action {
            Action::Close => ("close", "window-close-symbolic"),
            Action::Minimize => ("minimize", "window-minimize-symbolic"),
            Action::Maximize => ("maximize", "window-maximize-symbolic"),
        };
        let (look, width, height) = look(app, class, icon, false)?;
        let restore = match action {
            Action::Maximize => self::look(app, class, "window-restore-symbolic", true)?.0,
            _ => None,
        };
        Ok(WindowButton {
            action,
            width,
            height,
            look,
            restore,
        })
    }

    fn look(
        app: &gdk::Window,
        class: &str,
        icon: &str,
        maximized: bool,
    ) -> Result<(Option<Look>, i32, i32), String> {
        use gtk::StateFlags as S;
        let draw = |state| draw(app, class, icon, maximized, state);
        let (normal, width, height) = draw(S::NORMAL)?;
        let Some(normal) = normal else {
            return Ok((None, width, height));
        };
        let state = |s| Ok::<_, String>(draw(s)?.0.unwrap_or_default());
        let look = Look {
            normal,
            hover: state(S::PRELIGHT)?,
            pressed: state(S::PRELIGHT | S::ACTIVE)?,
            unfocused: state(S::BACKDROP)?,
        };
        Ok((Some(look), width, height))
    }

    /// One button in one state. `None` if nothing can be seen of it. A new widget each time: an
    /// existing one would be caught in the middle of the theme's transition to the new state.
    fn draw(
        app: &gdk::Window,
        class: &str,
        icon: &str,
        maximized: bool,
        state: gtk::StateFlags,
    ) -> Result<(Option<String>, i32, i32), String> {
        // Screen pixels per pixel of the page.
        let target = f64::from(app.scale_factor()) * crate::scale::zoom();
        let window = gtk::OffscreenWindow::new();
        // Widgets take their scale from their window, and with it the theme's 1x or 2x pictures and
        // the size icons and shadows are made in. This has to come first: a later change starts a
        // transition too.
        match sharper(app, target) {
            Some(screen) => {
                window.set_screen(&screen);
                // Without a parent window GDK puts it under the default display's root window.
                let manager = gdk::DisplayManager::get();
                let main = manager.default_display();
                manager.set_default_display(&screen.display());
                window.realize();
                if let Some(main) = main {
                    manager.set_default_display(&main);
                }
            }
            None => {
                // An offscreen window has the scale of the one it is embedded in, or else 1.
                window.realize();
                let offscreen = window.window().ok_or("no offscreen window")?;
                offscreen.offscreen_window_set_embedder(app);
            }
        }
        if maximized {
            window.style_context().add_class("maximized");
        }
        let bar = gtk::HeaderBar::new();
        window.add(&bar);
        let button = gtk::Button::from_icon_name(Some(icon), gtk::IconSize::Menu);
        button.style_context().add_class("titlebutton");
        button.style_context().add_class(class);
        button.set_valign(gtk::Align::Center);
        button.set_state_flags(state, true);
        bar.pack_start(&button);
        window.show_all();
        let (_, size) = window.preferred_size();
        window.size_allocate(&gtk::Allocation::new(0, 0, size.width, size.height));
        let (width, height) = (button.allocated_width(), button.allocated_height());
        let image = paint(&button, width, height, target);
        // SAFETY: nothing else has a reference to this window.
        unsafe { window.destroy() };
        Ok((
            image.map_err(|e| format!("draw the window buttons: {e}"))?,
            width,
            height,
        ))
    }

    unsafe extern "C" {
        fn gdk_x11_display_set_window_scale(display: *mut gdk::ffi::GdkDisplay, scale: i32);
    }

    /// Where to draw for `target` screen pixels per pixel when that is more than GTK's whole scale: a
    /// screen of a second connection to the same X server, at the next whole scale. At 1.25 on
    /// Xwayland GTK's scale is 1, so themes hand over their 1x pictures (WhiteSur: 16px PNGs) and
    /// icons, which blur when enlarged; their 2x ones made smaller stay sharp. GTK picks them by the
    /// widget's scale, which comes from the display; the app's own one stays as it is.
    fn sharper(app: &gdk::Window, target: f64) -> Option<gdk::Screen> {
        use glib::translate::ToGlibPtr;
        thread_local! {
            static SCALED: std::cell::RefCell<Option<(i32, gdk::Display)>> = const { std::cell::RefCell::new(None) };
        }
        let own = app.scale_factor();
        let whole = (target - 1e-6).ceil() as i32;
        let main = app.display();
        if whole <= own || !main.backend().is_x11() {
            return None;
        }
        SCALED.with_borrow_mut(|scaled| {
            if scaled.as_ref().is_none_or(|(s, _)| *s != whole) {
                let display = gdk::Display::open(&main.name())?;
                // SAFETY: an X11 display (same server as `main`), alive for the call.
                unsafe { gdk_x11_display_set_window_scale(display.to_glib_none().0, whole) };
                if let Some((_, old)) = scaled.replace((whole, display)) {
                    old.close();
                }
            }
            scaled.as_ref().map(|(_, d)| d.default_screen())
        })
    }

    /// The button at `scale` image pixels per pixel, whatever scale it was made for.
    fn paint(
        button: &gtk::Button,
        width: i32,
        height: i32,
        scale: f64,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let (w, h) = (
            (f64::from(width) * scale).round() as i32,
            (f64::from(height) * scale).round() as i32,
        );
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h)?;
        // The scale of the surface, not of the context: GTK looks at it to draw blurred shadows.
        surface.set_device_scale(scale, scale);
        button.draw(&cairo::Context::new(&surface)?);
        surface.set_device_scale(1.0, 1.0);
        surface.flush();
        if surface.data()?.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        let pixels = gdk::pixbuf_get_from_surface(&surface, 0, 0, w, h).ok_or("no pixels")?;
        let png = pixels.save_to_bufferv("png", &[])?;
        Ok(Some(format!(
            "data:image/png;base64,{}",
            glib::base64_encode(&png)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::{Action::*, parse_layout};

    #[test]
    fn decoration_layouts() {
        assert_eq!(
            parse_layout("close,minimize,maximize:"),
            (vec![Close, Minimize, Maximize], vec![])
        );
        assert_eq!(parse_layout("appmenu:close"), (vec![], vec![Close]));
        assert_eq!(
            parse_layout("icon:minimize,maximize,close"),
            (vec![], vec![Minimize, Maximize, Close])
        );
        assert_eq!(parse_layout(""), (vec![], vec![]));
    }
}
