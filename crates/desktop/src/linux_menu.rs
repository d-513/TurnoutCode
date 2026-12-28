//! Linux global menubar & keyboard shortcuts without an in-window GTK `MenuBar`.
//!
//! Tauri/muda on Linux always packs a `gtk::MenuBar` widget into the window above the webview.
//! Instead, we never attach an in-window bar:
//! * On desktops with a global menubar (KDE Plasma on Wayland or X11/Xwayland, XFCE/MATE/Budgie
//!   with `vala-panel-appmenu`, Unity, etc.), we export `com.canonical.dbusmenu` over the session
//!   D-Bus at `/com/canonical/dbusmenu` and register our window via:
//!   - **X11 / Xwayland**: `com.canonical.AppMenu.Registrar.RegisterWindow(xid, path)` (watching
//!     `NameOwnerChanged` so Plasma/panel restarts and late-added widgets re-register automatically).
//!   - **Wayland**: `org_kde_kwin_appmenu_manager` on GDK's own `wl_display` (using a private
//!     `wl_event_queue` so GTK's event loop is never disturbed, and re-binding on every `map`
//!     because GTK3 recreates `wl_surface` after hide-to-tray).
//! * On desktops without a global menubar (GNOME, Sway, Hyprland, i3, etc.), registration is a
//!   silent no-op and zero UI chrome is added.
//! * App keyboard shortcuts (`Ctrl+Q`, `Ctrl+Shift+N`, `Ctrl+K`, `Ctrl+R`, `Ctrl+0/+/-`, `Ctrl+,`,
//!   `F11`) are handled directly on the `gtk::ApplicationWindow` so they work whether or not a
//!   global menubar is present.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_int, c_void},
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

use futures::StreamExt;
use gtk::{gdk, glib, glib::translate::ToGlibPtr, prelude::*};
use tauri::{AppHandle, Manager};
use zbus::{
    Connection,
    fdo::DBusProxy,
    interface,
    object_server::SignalEmitter,
    zvariant::{Array, Dict, ObjectPath, OwnedValue, Signature, StructureBuilder, Type, Value},
};

use crate::menu;

const DBUS_MENU_PATH: &str = "/com/canonical/dbusmenu";
const REGISTRAR_BUS: &str = "com.canonical.AppMenu.Registrar";
const REGISTRAR_PATH: &str = "/com/canonical/AppMenu/Registrar";
const REGISTRAR_IFACE: &str = "com.canonical.AppMenu.Registrar";

/// Install Linux global menubar export and native window keyboard shortcuts.
pub fn install(app: &AppHandle) {
    let Some(window) = app.get_webview_window(crate::MAIN_WINDOW) else {
        tracing::warn!("main window not found; skipping Linux menu setup");
        return;
    };
    let gtk_window = match window.gtk_window() {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = %e, "cannot access GTK window for Linux menu");
            return;
        }
    };

    install_shortcuts(&gtk_window, app.clone());

    let app_for_dbus = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = start_dbus_menu(app_for_dbus).await {
            tracing::debug!(error = %e, "session D-Bus global menu unavailable");
        }
    });
}

// ---------------------------------------------------------------------------
// Native window keyboard shortcuts (active with or without a global menubar)
// ---------------------------------------------------------------------------

fn install_shortcuts(gtk_window: &gtk::ApplicationWindow, app: AppHandle) {
    gtk_window.connect_key_press_event(move |_, event| {
        let keyval = event.keyval();
        let mods = event.state() & gtk::accelerator_get_default_mod_mask();
        let Some(id) = shortcut_id(keyval, mods) else {
            return glib::Propagation::Proceed;
        };
        menu::dispatch_id(&app, id);
        glib::Propagation::Stop
    });
}

fn shortcut_id(keyval: gdk::keys::Key, mods: gdk::ModifierType) -> Option<&'static str> {
    use gdk::ModifierType as M;
    use gdk::keys::constants as k;

    let ctrl = mods.contains(M::CONTROL_MASK);
    let shift = mods.contains(M::SHIFT_MASK);
    let alt_or_super = mods.intersects(M::MOD1_MASK | M::SUPER_MASK | M::META_MASK | M::HYPER_MASK);
    if alt_or_super {
        return None;
    }

    if !ctrl && !shift && keyval == k::F11 {
        return Some(menu::ID_FULLSCREEN);
    }
    if !ctrl {
        return None;
    }

    if shift {
        return match keyval {
            k::N | k::n => Some(menu::ID_NEW_CHAT),
            // On US and many other layouts `+` requires Shift.
            k::plus | k::equal | k::KP_Add => Some(menu::ID_ZOOM_IN),
            _ => None,
        };
    }

    match keyval {
        k::q | k::Q => Some(menu::ID_QUIT),
        k::k | k::K => Some(menu::ID_PALETTE),
        k::r | k::R => Some(menu::ID_RELOAD),
        k::_0 | k::KP_0 => Some(menu::ID_ZOOM_RESET),
        k::equal | k::plus | k::KP_Add => Some(menu::ID_ZOOM_IN),
        k::minus | k::KP_Subtract => Some(menu::ID_ZOOM_OUT),
        k::comma => Some(menu::ID_SETTINGS),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Menu tree model (`com.canonical.dbusmenu`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct MenuNode {
    id: i32,
    kind: NodeKind,
    children: Vec<MenuNode>,
}

#[derive(Clone, Debug)]
enum NodeKind {
    Root,
    Submenu {
        label: &'static str,
    },
    Item {
        label: &'static str,
        action_id: &'static str,
        shortcut: Option<&'static [&'static str]>,
    },
    Separator,
}

impl MenuNode {
    fn properties(&self) -> HashMap<String, OwnedValue> {
        let mut map = HashMap::new();
        match &self.kind {
            NodeKind::Root => {
                insert_str(&mut map, "children-display", "submenu");
            }
            NodeKind::Submenu { label } => {
                insert_str(&mut map, "label", label);
                insert_bool(&mut map, "enabled", true);
                insert_bool(&mut map, "visible", true);
                insert_str(&mut map, "children-display", "submenu");
            }
            NodeKind::Item {
                label, shortcut, ..
            } => {
                insert_str(&mut map, "label", label);
                insert_bool(&mut map, "enabled", true);
                insert_bool(&mut map, "visible", true);
                if let Some(keys) = shortcut {
                    let combos: Vec<Vec<String>> =
                        vec![keys.iter().map(|s| (*s).to_string()).collect()];
                    if let Ok(v) = OwnedValue::try_from(Value::from(combos)) {
                        map.insert("shortcut".into(), v);
                    }
                }
            }
            NodeKind::Separator => {
                insert_str(&mut map, "type", "separator");
                insert_bool(&mut map, "visible", true);
            }
        }
        map
    }

    fn filtered_properties(&self, wanted: &[String]) -> HashMap<String, OwnedValue> {
        let mut props = self.properties();
        if !wanted.is_empty() {
            props.retain(|k, _| wanted.iter().any(|w| w == k));
        }
        props
    }

    fn find(&self, id: i32) -> Option<&MenuNode> {
        if self.id == id {
            return Some(self);
        }
        for child in &self.children {
            if let Some(found) = child.find(id) {
                return Some(found);
            }
        }
        None
    }

    fn to_layout(&self, recursion_depth: i32, property_names: &[String]) -> LayoutNode {
        let children = if recursion_depth == 0 {
            Vec::new()
        } else {
            let next_depth = if recursion_depth < 0 {
                -1
            } else {
                recursion_depth - 1
            };
            self.children
                .iter()
                .map(|c| layout_node_to_owned_value(c.to_layout(next_depth, property_names)))
                .collect()
        };
        LayoutNode(self.id, self.filtered_properties(property_names), children)
    }
}

fn insert_str(map: &mut HashMap<String, OwnedValue>, key: &str, val: &str) {
    if let Ok(v) = OwnedValue::try_from(Value::from(val)) {
        map.insert(key.into(), v);
    }
}

fn insert_bool(map: &mut HashMap<String, OwnedValue>, key: &str, val: bool) {
    if let Ok(v) = OwnedValue::try_from(Value::from(val)) {
        map.insert(key.into(), v);
    }
}

#[derive(Clone, Debug, serde::Serialize, Type)]
struct LayoutNode(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn layout_node_to_owned_value(node: LayoutNode) -> OwnedValue {
    let mut b = StructureBuilder::new();
    b.push_value(Value::I32(node.0));
    let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
    for (k, v) in node.1 {
        dict.append(Value::from(k), Value::Value(Box::new(Value::from(v))))
            .expect("valid dbusmenu property entry");
    }
    b.push_value(Value::Dict(dict));
    let mut arr = Array::new(&Signature::Variant);
    for child in node.2 {
        arr.append(Value::Value(Box::new(Value::from(child))))
            .expect("valid dbusmenu child entry");
    }
    b.push_value(Value::Array(arr));
    let s = b.build().expect("non-empty dbusmenu layout structure");
    OwnedValue::try_from(Value::Structure(s)).expect("valid dbusmenu layout value")
}

struct TreeBuilder {
    next_id: std::cell::Cell<i32>,
}

impl TreeBuilder {
    fn new() -> Self {
        Self {
            next_id: std::cell::Cell::new(1),
        }
    }

    fn alloc(&self) -> i32 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    fn item(
        &self,
        label: &'static str,
        action_id: &'static str,
        shortcut: Option<&'static [&'static str]>,
    ) -> MenuNode {
        MenuNode {
            id: self.alloc(),
            kind: NodeKind::Item {
                label,
                action_id,
                shortcut,
            },
            children: Vec::new(),
        }
    }

    fn sep(&self) -> MenuNode {
        MenuNode {
            id: self.alloc(),
            kind: NodeKind::Separator,
            children: Vec::new(),
        }
    }

    fn submenu(&self, label: &'static str, children: Vec<MenuNode>) -> MenuNode {
        MenuNode {
            id: self.alloc(),
            kind: NodeKind::Submenu { label },
            children,
        }
    }
}

fn build_menu_tree() -> MenuNode {
    let b = TreeBuilder::new();

    let file = b.submenu(
        "_File",
        vec![
            b.item(
                "_New Chat",
                menu::ID_NEW_CHAT,
                Some(&["Control", "Shift", "N"]),
            ),
            b.item("_Projects", menu::ID_PROJECTS, None),
            b.sep(),
            b.item("_Close Window", menu::ID_CLOSE_WINDOW, None),
            b.sep(),
            b.item("_Quit Turnout", menu::ID_QUIT, Some(&["Control", "Q"])),
        ],
    );

    let edit = b.submenu(
        "_Edit",
        vec![
            b.item("_Undo", menu::ID_UNDO, Some(&["Control", "Z"])),
            b.item("_Redo", menu::ID_REDO, Some(&["Control", "Shift", "Z"])),
            b.sep(),
            b.item("Cu_t", menu::ID_CUT, Some(&["Control", "X"])),
            b.item("_Copy", menu::ID_COPY, Some(&["Control", "C"])),
            b.item("_Paste", menu::ID_PASTE, Some(&["Control", "V"])),
            b.item("Select _All", menu::ID_SELECT_ALL, Some(&["Control", "A"])),
        ],
    );

    let view = b.submenu(
        "_View",
        vec![
            b.item(
                "Command _Palette…",
                menu::ID_PALETTE,
                Some(&["Control", "K"]),
            ),
            b.item("Toggle _Sidebar", menu::ID_TOGGLE_SIDEBAR, None),
            b.sep(),
            b.item("_Reload", menu::ID_RELOAD, Some(&["Control", "R"])),
            b.sep(),
            b.item("_Actual Size", menu::ID_ZOOM_RESET, Some(&["Control", "0"])),
            b.item("Zoom _In", menu::ID_ZOOM_IN, Some(&["Control", "plus"])),
            b.item("Zoom _Out", menu::ID_ZOOM_OUT, Some(&["Control", "minus"])),
            b.sep(),
            b.item("Toggle _Full Screen", menu::ID_FULLSCREEN, Some(&["F11"])),
        ],
    );

    let go = b.submenu(
        "_Go",
        vec![
            b.item("_Back", menu::ID_BACK, None),
            b.item("_Forward", menu::ID_FORWARD, None),
            b.sep(),
            b.item("_Projects", menu::ID_PROJECTS, None),
            b.item("_Nodes", menu::ID_NODES, None),
            b.item("_Settings…", menu::ID_SETTINGS, Some(&["Control", "comma"])),
        ],
    );

    let window = b.submenu(
        "_Window",
        vec![
            b.item("_Minimize", menu::ID_MINIMIZE, None),
            b.item("Ma_ximize", menu::ID_MAXIMIZE, None),
            b.sep(),
            b.item("_Close Window", menu::ID_CLOSE_WINDOW, None),
        ],
    );

    MenuNode {
        id: 0,
        kind: NodeKind::Root,
        children: vec![file, edit, view, go, window],
    }
}

// ---------------------------------------------------------------------------
// `com.canonical.dbusmenu` D-Bus interface
// ---------------------------------------------------------------------------

struct DbusMenu {
    root: Arc<MenuNode>,
    app: AppHandle,
}

#[interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, LayoutNode)> {
        let node = self
            .root
            .find(parent_id)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("unknown menu id {parent_id}")))?;
        Ok((1, node.to_layout(recursion_depth, &property_names)))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        ids.into_iter()
            .filter_map(|id| {
                self.root
                    .find(id)
                    .map(|n| (id, n.filtered_properties(&property_names)))
            })
            .collect()
    }

    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
        let node = self
            .root
            .find(id)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("unknown menu id {id}")))?;
        node.properties()
            .remove(&name)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("unknown property {name}")))
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        if let Some(MenuNode {
            kind: NodeKind::Item { action_id, .. },
            ..
        }) = self.root.find(id)
        {
            let app = self.app.clone();
            let action = *action_id;
            let _ = self.app.run_on_main_thread(move || {
                menu::dispatch_id(&app, action);
            });
        }
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        let mut not_found = Vec::new();
        for (id, event_id, data, ts) in events {
            if self.root.find(id).is_none() {
                not_found.push(id);
            } else {
                self.event(id, event_id, data, ts);
            }
        }
        not_found
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(signal)]
    async fn items_properties_updated(
        emitter: &SignalEmitter<'_>,
        updated_props: Vec<(i32, HashMap<String, OwnedValue>)>,
        removed_props: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn item_activation_requested(
        emitter: &SignalEmitter<'_>,
        id: i32,
        timestamp: u32,
    ) -> zbus::Result<()>;
}

// ---------------------------------------------------------------------------
// D-Bus startup + X11/Xwayland & Wayland window registration
// ---------------------------------------------------------------------------

async fn start_dbus_menu(app: AppHandle) -> zbus::Result<()> {
    let conn = Connection::session().await?;
    let service_name = conn
        .unique_name()
        .ok_or_else(|| zbus::Error::Failure("D-Bus session has no unique name".into()))?
        .to_string();

    let dbus_menu = DbusMenu {
        root: Arc::new(build_menu_tree()),
        app: app.clone(),
    };
    conn.object_server().at(DBUS_MENU_PATH, dbus_menu).await?;

    let current_xid = Arc::new(AtomicU32::new(0));
    let conn_for_main = conn.clone();
    let xid_for_main = current_xid.clone();
    let app_for_main = app.clone();

    // Attach to the GTK window on the GTK main thread.
    let _ = app.run_on_main_thread(move || {
        attach_to_window(&app_for_main, conn_for_main, service_name, xid_for_main);
    });

    // Keep the D-Bus connection alive for the lifetime of the app, and re-register on X11 whenever
    // `com.canonical.AppMenu.Registrar` (re)appears (e.g., Plasma/panel restart or late-added widget).
    watch_registrar(conn, current_xid).await;
    Ok(())
}

async fn watch_registrar(conn: Connection, current_xid: Arc<AtomicU32>) {
    let Ok(dbus) = DBusProxy::new(&conn).await else {
        std::future::pending::<()>().await;
        return;
    };
    let Ok(mut stream) = dbus.receive_name_owner_changed().await else {
        std::future::pending::<()>().await;
        return;
    };
    while let Some(sig) = stream.next().await {
        let Ok(args) = sig.args() else {
            continue;
        };
        if args.name().as_str() == REGISTRAR_BUS && args.new_owner().is_some() {
            let xid = current_xid.load(Ordering::Relaxed);
            if xid != 0 {
                register_x11_window(&conn, xid).await;
            }
        }
    }
}

fn attach_to_window(
    app: &AppHandle,
    conn: Connection,
    service_name: String,
    current_xid: Arc<AtomicU32>,
) {
    let Some(window) = app.get_webview_window(crate::MAIN_WINDOW) else {
        return;
    };
    let Ok(gtk_window) = window.gtk_window() else {
        return;
    };
    let Some(display) = gdk::Display::default() else {
        return;
    };

    if display.backend().is_x11() {
        attach_x11(&gtk_window, conn, current_xid);
    } else if display.backend().is_wayland() {
        wayland::attach(&gtk_window, &display, service_name);
    }
}

// ---------------------------------------------------------------------------
// X11 / Xwayland: `com.canonical.AppMenu.Registrar`
// ---------------------------------------------------------------------------

fn attach_x11(gtk_window: &gtk::ApplicationWindow, conn: Connection, current_xid: Arc<AtomicU32>) {
    let register = {
        let conn = conn.clone();
        let current_xid = current_xid.clone();
        move |w: &gtk::ApplicationWindow| {
            let Some(gdk_win) = w.window() else {
                return;
            };
            let Some(xid) = gdk_x11_window_xid(&gdk_win) else {
                return;
            };
            current_xid.store(xid, Ordering::Relaxed);
            let conn = conn.clone();
            tauri::async_runtime::spawn(async move {
                register_x11_window(&conn, xid).await;
            });
        }
    };

    let unregister = {
        let conn = conn.clone();
        let current_xid = current_xid.clone();
        move || {
            let xid = current_xid.swap(0, Ordering::Relaxed);
            if xid != 0 {
                let conn = conn.clone();
                tauri::async_runtime::spawn(async move {
                    unregister_x11_window(&conn, xid).await;
                });
            }
        }
    };

    if gtk_window.is_mapped() {
        register(gtk_window);
    }
    gtk_window.connect_map(move |w| register(w));
    let unreg_unmap = unregister.clone();
    gtk_window.connect_unmap(move |_| unreg_unmap());
    gtk_window.connect_destroy(move |_| unregister());
}

fn gdk_x11_window_xid(gdk_window: &gdk::Window) -> Option<u32> {
    type FnType = unsafe extern "C" fn(*mut gdk::ffi::GdkWindow) -> libc::c_ulong;
    // SAFETY: `gdk_x11_window_get_xid` is resolved from the already-loaded libgdk-3; only called
    // when `display.backend().is_x11()` is true.
    unsafe {
        let sym = libc::dlsym(libc::RTLD_DEFAULT, c"gdk_x11_window_get_xid".as_ptr());
        if sym.is_null() {
            return None;
        }
        let f: FnType = std::mem::transmute(sym);
        let xid = f(gdk_window.to_glib_none().0);
        u32::try_from(xid).ok().filter(|&id| id != 0)
    }
}

async fn register_x11_window(conn: &Connection, xid: u32) {
    let Ok(path) = ObjectPath::try_from(DBUS_MENU_PATH) else {
        return;
    };
    match conn
        .call_method(
            Some(REGISTRAR_BUS),
            REGISTRAR_PATH,
            Some(REGISTRAR_IFACE),
            "RegisterWindow",
            &(xid, path),
        )
        .await
    {
        Ok(_) => tracing::debug!(xid, "registered global menu with AppMenu.Registrar"),
        Err(e) => tracing::debug!(xid, error = %e, "no AppMenu.Registrar active"),
    }
}

async fn unregister_x11_window(conn: &Connection, xid: u32) {
    let _ = conn
        .call_method(
            Some(REGISTRAR_BUS),
            REGISTRAR_PATH,
            Some(REGISTRAR_IFACE),
            "UnregisterWindow",
            &(xid,),
        )
        .await;
}

// ---------------------------------------------------------------------------
// Wayland: `org_kde_kwin_appmenu_manager` / `org_kde_kwin_appmenu`
// ---------------------------------------------------------------------------

mod wayland {
    use super::*;

    #[repr(C)]
    struct WlMessage {
        name: *const c_char,
        signature: *const c_char,
        types: *const *const WlInterface,
    }

    #[repr(C)]
    struct WlInterface {
        name: *const c_char,
        version: c_int,
        method_count: c_int,
        methods: *const WlMessage,
        event_count: c_int,
        events: *const WlMessage,
    }

    // SAFETY: Wayland interface descriptors are immutable static metadata after initialization.
    unsafe impl Sync for WlInterface {}
    unsafe impl Send for WlInterface {}

    #[repr(C)]
    #[derive(Copy, Clone)]
    union WlArgument {
        i: i32,
        u: u32,
        s: *const c_char,
        o: *mut c_void,
        n: u32,
    }

    #[repr(C)]
    struct WlRegistryListener {
        global: unsafe extern "C" fn(
            data: *mut c_void,
            registry: *mut c_void,
            name: u32,
            interface: *const c_char,
            version: u32,
        ),
        global_remove: unsafe extern "C" fn(data: *mut c_void, registry: *mut c_void, name: u32),
    }

    struct WlFns {
        gdk_display_get_wl_display: unsafe extern "C" fn(*mut gdk::ffi::GdkDisplay) -> *mut c_void,
        gdk_window_get_wl_surface: unsafe extern "C" fn(*mut gdk::ffi::GdkWindow) -> *mut c_void,
        proxy_create_wrapper: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        proxy_wrapper_destroy: unsafe extern "C" fn(*mut c_void),
        display_create_queue: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        event_queue_destroy: unsafe extern "C" fn(*mut c_void),
        proxy_set_queue: unsafe extern "C" fn(*mut c_void, *mut c_void),
        display_roundtrip_queue: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
        display_flush: unsafe extern "C" fn(*mut c_void) -> c_int,
        proxy_add_listener:
            unsafe extern "C" fn(*mut c_void, *const WlRegistryListener, *mut c_void) -> c_int,
        proxy_destroy: unsafe extern "C" fn(*mut c_void),
        proxy_marshal_array_constructor: unsafe extern "C" fn(
            *mut c_void,
            u32,
            *mut WlArgument,
            *const WlInterface,
        ) -> *mut c_void,
        proxy_marshal_array_constructor_versioned: unsafe extern "C" fn(
            *mut c_void,
            u32,
            *mut WlArgument,
            *const WlInterface,
            u32,
        ) -> *mut c_void,
        proxy_marshal_array: unsafe extern "C" fn(*mut c_void, u32, *mut WlArgument),
        wl_registry_interface: *const WlInterface,
        wl_surface_interface: *const WlInterface,
    }

    // SAFETY: Function pointers and immutable libwayland interface descriptors.
    unsafe impl Sync for WlFns {}
    unsafe impl Send for WlFns {}

    struct Protocols {
        manager_iface: *const WlInterface,
        appmenu_iface: *const WlInterface,
    }

    // SAFETY: Static leaked immutable Wayland interface descriptors.
    unsafe impl Sync for Protocols {}
    unsafe impl Send for Protocols {}

    unsafe fn sym<T>(name: &CStr) -> Option<T> {
        let p = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        if p.is_null() {
            return None;
        }
        Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
    }

    fn wl_fns() -> Option<&'static WlFns> {
        static FNS: OnceLock<Option<WlFns>> = OnceLock::new();
        FNS.get_or_init(|| unsafe {
            Some(WlFns {
                gdk_display_get_wl_display: sym(c"gdk_wayland_display_get_wl_display")?,
                gdk_window_get_wl_surface: sym(c"gdk_wayland_window_get_wl_surface")?,
                proxy_create_wrapper: sym(c"wl_proxy_create_wrapper")?,
                proxy_wrapper_destroy: sym(c"wl_proxy_wrapper_destroy")?,
                display_create_queue: sym(c"wl_display_create_queue")?,
                event_queue_destroy: sym(c"wl_event_queue_destroy")?,
                proxy_set_queue: sym(c"wl_proxy_set_queue")?,
                display_roundtrip_queue: sym(c"wl_display_roundtrip_queue")?,
                display_flush: sym(c"wl_display_flush")?,
                proxy_add_listener: sym(c"wl_proxy_add_listener")?,
                proxy_destroy: sym(c"wl_proxy_destroy")?,
                proxy_marshal_array_constructor: sym(c"wl_proxy_marshal_array_constructor")?,
                proxy_marshal_array_constructor_versioned: sym(
                    c"wl_proxy_marshal_array_constructor_versioned",
                )?,
                proxy_marshal_array: sym(c"wl_proxy_marshal_array")?,
                wl_registry_interface: sym(c"wl_registry_interface")?,
                wl_surface_interface: sym(c"wl_surface_interface")?,
            })
        })
        .as_ref()
    }

    fn protocols(wl: &WlFns) -> &'static Protocols {
        static PROTOS: OnceLock<Protocols> = OnceLock::new();
        PROTOS.get_or_init(|| {
            // `org_kde_kwin_appmenu` v1:
            //   0: set_address(service_name: string, object_path: string) -> "ss"
            //   1: release() -> ""
            let set_address_types: &'static [*const WlInterface] =
                Box::leak(Box::new([std::ptr::null(), std::ptr::null()]));
            let appmenu_methods: &'static [WlMessage] = Box::leak(Box::new([
                WlMessage {
                    name: c"set_address".as_ptr(),
                    signature: c"ss".as_ptr(),
                    types: set_address_types.as_ptr(),
                },
                WlMessage {
                    name: c"release".as_ptr(),
                    signature: c"".as_ptr(),
                    types: std::ptr::null(),
                },
            ]));
            let appmenu_iface: &'static WlInterface = Box::leak(Box::new(WlInterface {
                name: c"org_kde_kwin_appmenu".as_ptr(),
                version: 1,
                method_count: appmenu_methods.len() as c_int,
                methods: appmenu_methods.as_ptr(),
                event_count: 0,
                events: std::ptr::null(),
            }));

            // `org_kde_kwin_appmenu_manager` v1:
            //   0: create(id: new_id<org_kde_kwin_appmenu>, surface: object<wl_surface>) -> "no"
            let create_types: &'static [*const WlInterface] = Box::leak(Box::new([
                appmenu_iface as *const _,
                wl.wl_surface_interface,
            ]));
            let manager_methods: &'static [WlMessage] = Box::leak(Box::new([WlMessage {
                name: c"create".as_ptr(),
                signature: c"no".as_ptr(),
                types: create_types.as_ptr(),
            }]));
            let manager_iface: &'static WlInterface = Box::leak(Box::new(WlInterface {
                name: c"org_kde_kwin_appmenu_manager".as_ptr(),
                version: 1,
                method_count: manager_methods.len() as c_int,
                methods: manager_methods.as_ptr(),
                event_count: 0,
                events: std::ptr::null(),
            }));

            Protocols {
                manager_iface,
                appmenu_iface,
            }
        })
    }

    struct GlobalMatch {
        name: u32,
        version: u32,
        found: bool,
    }

    unsafe extern "C" fn on_global(
        data: *mut c_void,
        _registry: *mut c_void,
        name: u32,
        interface: *const c_char,
        version: u32,
    ) {
        if interface.is_null() {
            return;
        }
        let iface = unsafe { CStr::from_ptr(interface) };
        if iface == c"org_kde_kwin_appmenu_manager" {
            let m = unsafe { &mut *(data as *mut GlobalMatch) };
            m.name = name;
            m.version = version.min(1);
            m.found = true;
        }
    }

    unsafe extern "C" fn on_global_remove(_data: *mut c_void, _registry: *mut c_void, _name: u32) {}

    /// Bind `org_kde_kwin_appmenu_manager` on GDK's `wl_display` using a private `wl_event_queue`
    /// so we never interfere with GTK's Wayland event dispatch. Returns `None` on compositors that
    /// do not advertise KDE's appmenu protocol (GNOME, Sway, Hyprland, etc.).
    fn bind_manager(wl: &WlFns, wl_display: *mut c_void) -> Option<*mut c_void> {
        let protos = protocols(wl);
        unsafe {
            let queue = (wl.display_create_queue)(wl_display);
            if queue.is_null() {
                return None;
            }
            let wrapper = (wl.proxy_create_wrapper)(wl_display);
            if wrapper.is_null() {
                (wl.event_queue_destroy)(queue);
                return None;
            }
            (wl.proxy_set_queue)(wrapper, queue);

            // wl_display::get_registry (opcode 1, signature "n")
            let mut get_reg_args = [WlArgument { n: 0 }];
            let registry = (wl.proxy_marshal_array_constructor)(
                wrapper,
                1,
                get_reg_args.as_mut_ptr(),
                wl.wl_registry_interface,
            );
            if registry.is_null() {
                (wl.proxy_wrapper_destroy)(wrapper);
                (wl.event_queue_destroy)(queue);
                return None;
            }

            let listener = WlRegistryListener {
                global: on_global,
                global_remove: on_global_remove,
            };
            let mut found = GlobalMatch {
                name: 0,
                version: 0,
                found: false,
            };
            (wl.proxy_add_listener)(registry, &listener, (&mut found as *mut GlobalMatch).cast());
            let rc = (wl.display_roundtrip_queue)(wl_display, queue);

            let manager = if rc >= 0 && found.found {
                // wl_registry::bind (opcode 0, signature "usun")
                let mut bind_args = [
                    WlArgument { u: found.name },
                    WlArgument {
                        s: (*protos.manager_iface).name,
                    },
                    WlArgument { u: found.version },
                    WlArgument { n: 0 },
                ];
                let m = (wl.proxy_marshal_array_constructor_versioned)(
                    registry,
                    0,
                    bind_args.as_mut_ptr(),
                    protos.manager_iface,
                    found.version,
                );
                if m.is_null() {
                    None
                } else {
                    // Detach from the temporary queue before destroying the queue.
                    (wl.proxy_set_queue)(m, std::ptr::null_mut());
                    Some(m)
                }
            } else {
                None
            };

            (wl.proxy_destroy)(registry);
            (wl.proxy_wrapper_destroy)(wrapper);
            (wl.event_queue_destroy)(queue);
            manager
        }
    }

    struct WaylandMenuState {
        wl: &'static WlFns,
        wl_display: *mut c_void,
        manager: *mut c_void,
        active_appmenu: Option<*mut c_void>,
        service: CString,
        path: CString,
    }

    impl WaylandMenuState {
        fn bind_surface(&mut self, gtk_window: &gtk::ApplicationWindow) {
            self.release_surface();
            let Some(gdk_win) = gtk_window.window() else {
                return;
            };
            let surface = unsafe { (self.wl.gdk_window_get_wl_surface)(gdk_win.to_glib_none().0) };
            if surface.is_null() {
                return;
            }
            let protos = protocols(self.wl);
            unsafe {
                // org_kde_kwin_appmenu_manager::create (opcode 0, signature "no")
                let mut create_args = [WlArgument { n: 0 }, WlArgument { o: surface }];
                let appmenu = (self.wl.proxy_marshal_array_constructor)(
                    self.manager,
                    0,
                    create_args.as_mut_ptr(),
                    protos.appmenu_iface,
                );
                if appmenu.is_null() {
                    return;
                }
                // org_kde_kwin_appmenu::set_address (opcode 0, signature "ss")
                let mut addr_args = [
                    WlArgument {
                        s: self.service.as_ptr(),
                    },
                    WlArgument {
                        s: self.path.as_ptr(),
                    },
                ];
                (self.wl.proxy_marshal_array)(appmenu, 0, addr_args.as_mut_ptr());
                (self.wl.display_flush)(self.wl_display);
                self.active_appmenu = Some(appmenu);
            }
            tracing::debug!(
                service = ?self.service,
                path = ?self.path,
                "bound Wayland org_kde_kwin_appmenu for surface"
            );
        }

        fn release_surface(&mut self) {
            if let Some(appmenu) = self.active_appmenu.take() {
                unsafe {
                    // org_kde_kwin_appmenu::release (opcode 1, signature "")
                    (self.wl.proxy_marshal_array)(appmenu, 1, std::ptr::null_mut());
                    (self.wl.proxy_destroy)(appmenu);
                    (self.wl.display_flush)(self.wl_display);
                }
            }
        }
    }

    impl Drop for WaylandMenuState {
        fn drop(&mut self) {
            self.release_surface();
            unsafe {
                (self.wl.proxy_destroy)(self.manager);
            }
        }
    }

    pub fn attach(
        gtk_window: &gtk::ApplicationWindow,
        display: &gdk::Display,
        service_name: String,
    ) {
        let Some(wl) = wl_fns() else {
            tracing::debug!("libwayland-client symbols unavailable; skipping Wayland global menu");
            return;
        };
        let wl_display = unsafe { (wl.gdk_display_get_wl_display)(display.to_glib_none().0) };
        if wl_display.is_null() {
            return;
        }
        let Some(manager) = bind_manager(wl, wl_display) else {
            tracing::debug!("compositor does not advertise org_kde_kwin_appmenu_manager");
            return;
        };
        let (Ok(service), Ok(path)) = (CString::new(service_name), CString::new(DBUS_MENU_PATH))
        else {
            unsafe { (wl.proxy_destroy)(manager) };
            return;
        };

        let state = Rc::new(RefCell::new(WaylandMenuState {
            wl,
            wl_display,
            manager,
            active_appmenu: None,
            service,
            path,
        }));

        if gtk_window.is_mapped() {
            state.borrow_mut().bind_surface(gtk_window);
        }
        let on_map = state.clone();
        gtk_window.connect_map(move |w| {
            on_map.borrow_mut().bind_surface(w);
        });
        let on_unmap = state.clone();
        gtk_window.connect_unmap(move |_| {
            on_unmap.borrow_mut().release_surface();
        });
        gtk_window.connect_destroy(move |_| {
            state.borrow_mut().release_surface();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_tree_has_expected_top_level_menus_and_unique_ids() {
        let root = build_menu_tree();
        assert_eq!(root.id, 0);
        let labels: Vec<&str> = root
            .children
            .iter()
            .filter_map(|c| match c.kind {
                NodeKind::Submenu { label } => Some(label),
                _ => None,
            })
            .collect();
        assert_eq!(labels, vec!["_File", "_Edit", "_View", "_Go", "_Window"]);

        let mut seen = std::collections::HashSet::new();
        fn visit(n: &MenuNode, seen: &mut std::collections::HashSet<i32>) {
            assert!(seen.insert(n.id), "duplicate menu id {}", n.id);
            for c in &n.children {
                visit(c, seen);
            }
        }
        visit(&root, &mut seen);
    }

    #[test]
    fn layout_respects_recursion_depth_and_property_filter() {
        let root = build_menu_tree();

        let shallow = root.to_layout(0, &[]);
        assert_eq!(shallow.0, 0);
        assert!(shallow.2.is_empty());

        let one_level = root.to_layout(1, &["label".into()]);
        assert_eq!(one_level.0, 0);
        assert!(one_level.1.is_empty()); // root has only children-display
        assert_eq!(one_level.2.len(), 5);

        let full = root.to_layout(-1, &[]);
        assert_eq!(full.2.len(), 5);
        // Verify child structures retain their properties and nested children.
        let Value::Structure(first_menu) = Value::from(full.2[0].clone()) else {
            panic!("expected structure for first top-level menu");
        };
        let fields = first_menu.fields();
        assert_eq!(fields.len(), 3);
        let Value::Dict(props) = &fields[1] else {
            panic!("expected dict for menu properties");
        };
        assert!(
            props.get::<&str, Value>(&"label").ok().flatten().is_some(),
            "top-level submenu must carry label property"
        );
        let Value::Array(children) = &fields[2] else {
            panic!("expected array for submenu children");
        };
        assert!(!children.is_empty(), "File submenu must have children");
    }

    #[test]
    fn shortcuts_map_and_ignore_wrong_modifiers() {
        use gdk::ModifierType as M;
        use gdk::keys::constants as k;

        assert_eq!(shortcut_id(k::q, M::CONTROL_MASK), Some(menu::ID_QUIT));
        assert_eq!(
            shortcut_id(k::N, M::CONTROL_MASK | M::SHIFT_MASK),
            Some(menu::ID_NEW_CHAT)
        );
        assert_eq!(shortcut_id(k::n, M::CONTROL_MASK), None);
        assert_eq!(shortcut_id(k::k, M::CONTROL_MASK), Some(menu::ID_PALETTE));
        assert_eq!(shortcut_id(k::r, M::CONTROL_MASK), Some(menu::ID_RELOAD));
        assert_eq!(
            shortcut_id(k::_0, M::CONTROL_MASK),
            Some(menu::ID_ZOOM_RESET)
        );
        assert_eq!(
            shortcut_id(k::equal, M::CONTROL_MASK),
            Some(menu::ID_ZOOM_IN)
        );
        assert_eq!(
            shortcut_id(k::plus, M::CONTROL_MASK | M::SHIFT_MASK),
            Some(menu::ID_ZOOM_IN)
        );
        assert_eq!(
            shortcut_id(k::minus, M::CONTROL_MASK),
            Some(menu::ID_ZOOM_OUT)
        );
        assert_eq!(
            shortcut_id(k::comma, M::CONTROL_MASK),
            Some(menu::ID_SETTINGS)
        );
        assert_eq!(shortcut_id(k::F11, M::empty()), Some(menu::ID_FULLSCREEN));
        assert_eq!(shortcut_id(k::F11, M::CONTROL_MASK), None);
        // Alt/Super must not trigger Ctrl shortcuts.
        assert_eq!(shortcut_id(k::q, M::CONTROL_MASK | M::MOD1_MASK), None);
        // Never hijack Ctrl+W or Ctrl+C at the GTK level.
        assert_eq!(shortcut_id(k::w, M::CONTROL_MASK), None);
        assert_eq!(shortcut_id(k::c, M::CONTROL_MASK), None);
    }
}
