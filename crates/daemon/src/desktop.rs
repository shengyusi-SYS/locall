//! The native tray is another view of the running node.

use std::{cmp::Reverse, path::PathBuf, time::Duration};

use anyhow::{Context, Result};
use arboard::Clipboard;
use dialoguer::console::truncate_str;
use locall_core::{Node, NodeView, RuntimeState};
use locall_manage::{EntryView, EntryViews};
use tokio::{runtime, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu},
};

use crate::Cli;

struct Controls {
    node: Node,
    data_dir: PathBuf,
    stop: CancellationToken,
}

enum Event {
    Ready(Controls),
    ForwardingChanged,
    Shortcuts(Vec<Shortcut>),
    Copy(String),
    Menu(MenuEvent),
    Exit,
}

#[cfg(target_os = "linux")]
type Sender = std::sync::mpsc::Sender<Event>;
#[cfg(not(target_os = "linux"))]
type Sender = winit::event_loop::EventLoopProxy<Event>;

#[derive(Clone)]
struct Events(Sender);

impl Events {
    fn send(&self, event: Event) {
        #[cfg(target_os = "linux")]
        let _ = self.0.send(event);
        #[cfg(not(target_os = "linux"))]
        let _ = self.0.send_event(event);
    }
}

pub(crate) fn run(runtime: &runtime::Runtime, cli: Cli) -> Result<()> {
    #[cfg(target_os = "linux")]
    let (sender, receiver) = std::sync::mpsc::channel();
    #[cfg(not(target_os = "linux"))]
    let event_loop = match native_event_loop() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            eprintln!("{}", tr!("tray.failed", error = error));
            return super::run_cli(runtime, cli);
        }
    };
    #[cfg(not(target_os = "linux"))]
    let sender = event_loop.create_proxy();

    let mut session = Session {
        events: Events(sender),
        runtime: runtime.handle().clone(),
        tray: None,
    };
    let stop = CancellationToken::new();
    let backend = start_backend(runtime, cli, session.events.clone(), stop.clone());
    #[cfg(target_os = "linux")]
    for event in receiver {
        if !session.handle(event) {
            break;
        }
    }
    #[cfg(not(target_os = "linux"))]
    if let Err(error) = event_loop.run_app(&mut session) {
        tracing::warn!(%error, "desktop event loop closed");
    }
    drop(session);
    stop.cancel();
    runtime.block_on(backend).context(tr!("runtime.host"))?
}

fn start_backend(
    runtime: &runtime::Runtime,
    cli: Cli,
    events: Events,
    stop: CancellationToken,
) -> JoinHandle<Result<()>> {
    let ready = events.clone();
    let backend = runtime.spawn(super::execute(cli, stop, move |node, data_dir, stop| {
        ready.send(Event::Ready(Controls {
            node: node.clone(),
            data_dir: data_dir.into(),
            stop: stop.clone(),
        }));
        Ok(())
    }));
    runtime.spawn(async move {
        let result = backend.await;
        events.send(Event::Exit);
        result.context(tr!("runtime.backend"))?
    })
}

#[cfg(not(target_os = "linux"))]
fn native_event_loop() -> Result<winit::event_loop::EventLoop<Event>> {
    let mut builder = winit::event_loop::EventLoop::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_default_menu(false)
            .with_activate_ignoring_other_apps(false);
    }
    Ok(builder.build()?)
}

struct Session {
    events: Events,
    runtime: runtime::Handle,
    tray: Option<Tray>,
}

impl Session {
    fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Ready(controls) => match Tray::new(controls, &self.events, &self.runtime) {
                Ok(tray) => self.tray = Some(tray),
                Err(error) => tracing::debug!(%error, "tray unavailable in this desktop session"),
            },
            Event::ForwardingChanged => {
                if let Some(tray) = &mut self.tray {
                    tray.refresh();
                }
            }
            Event::Shortcuts(items) => {
                if let Some(tray) = &mut self.tray
                    && tray.state == RuntimeState::Running
                {
                    tray.set_shortcuts(items);
                }
            }
            Event::Copy(address) => {
                if let Some(tray) = &mut self.tray
                    && let Err(error) = tray.copy(address)
                {
                    tracing::warn!(%error, "could not copy the entry address");
                    crate::launcher::open_running(&self.runtime, tray.controls.data_dir.clone());
                }
            }
            Event::Menu(event) => {
                if let Some(tray) = &self.tray {
                    tray.activate(event, &self.runtime, &self.events);
                }
            }
            Event::Exit => return false,
        }
        true
    }
}

#[cfg(not(target_os = "linux"))]
impl winit::application::ApplicationHandler<Event> for Session {
    fn resumed(&mut self, _: &winit::event_loop::ActiveEventLoop) {}

    fn window_event(
        &mut self,
        _: &winit::event_loop::ActiveEventLoop,
        _: winit::window::WindowId,
        _: winit::event::WindowEvent,
    ) {
    }

    fn user_event(&mut self, event_loop: &winit::event_loop::ActiveEventLoop, event: Event) {
        if !self.handle(event) {
            event_loop.exit();
        }
    }
}

struct Tray {
    icon: TrayIcon,
    toggle: MenuItem,
    state: RuntimeState,
    controls: Controls,
    shortcuts: Vec<Shortcut>,
    clipboard: Option<Clipboard>,
}

#[derive(PartialEq, Eq)]
struct Shortcut {
    label: String,
    actions: Vec<(String, String)>,
}

fn menu_name(name: &str) -> String {
    truncate_str(name, 24, "…").replace('&', "&&")
}

fn shortcut(mut group: Vec<&EntryView>) -> Shortcut {
    let first = group[0];
    let service = menu_name(
        first
            .service_name
            .as_deref()
            .unwrap_or(tr!("common.service")),
    );
    let peer = menu_name(first.peer_name.as_deref().unwrap_or(tr!("common.device")));
    let label = format!("{service} · {peer}");
    if group.iter().filter(|v| v.web_url.is_some()).count() == 1 {
        group.truncate(1);
    }
    let actions = group
        .iter()
        .map(|view| {
            let name = if group.len() == 1 {
                label.clone()
            } else {
                menu_name(&crate::language::channel(
                    view.adapter_id.as_deref() == Some("sunshine"),
                    view.endpoint_name.as_deref().unwrap_or(tr!("list.port")),
                ))
            };
            let address = &view.entry.listen_addr;
            let action = if view.web_url.is_some() {
                let port = address.rsplit(':').next().unwrap_or_default();
                tr!("tray.open", name = name, port = port)
            } else {
                let protocol = if view.entry.protocol == locall_core::Protocol::Udp {
                    "UDP "
                } else {
                    ""
                };
                tr!(
                    "tray.copy",
                    name = name,
                    protocol = protocol,
                    address = address
                )
            };
            (view.entry.id.clone(), action)
        })
        .collect();
    Shortcut { label, actions }
}

async fn available_entries(node: &Node) -> Result<Option<EntryViews>> {
    let Some(mut views) = EntryViews::list(node).await? else {
        return Ok(None);
    };
    // An application opens via its primary address, never a media port.
    views
        .entries
        .retain(|view| view.access.usable() && view.primary);
    Ok(Some(views))
}

fn shortcuts(state: &NodeView, views: &[EntryView]) -> Vec<Shortcut> {
    let mut groups = crate::entries::by_service(views);
    groups.sort_by_cached_key(|group| {
        Reverse(
            group[0]
                .connection(state)
                .and_then(|link| link.last_attempt.as_ref())
                .filter(|attempt| attempt.error.is_none())
                .map(|attempt| attempt.at),
        )
    });
    groups.into_iter().take(3).map(shortcut).collect()
}

fn build_menu(toggle: &MenuItem, shortcuts: &[Shortcut]) -> Result<Menu> {
    let menu = Menu::new();
    menu.append(&MenuItem::with_id(
        "open",
        tr!("tray.dashboard"),
        true,
        None,
    ))?;
    if !shortcuts.is_empty() {
        menu.append(&PredefinedMenuItem::separator())?;
        for item in shortcuts {
            if let [(id, label)] = item.actions.as_slice() {
                menu.append(&MenuItem::with_id(id, label, true, None))?;
            } else {
                let submenu = Submenu::new(&item.label, true);
                for (id, label) in &item.actions {
                    submenu.append(&MenuItem::with_id(id, label, true, None))?;
                }
                menu.append(&submenu)?;
            }
        }
    }
    menu.append_items(&[
        &PredefinedMenuItem::separator(),
        toggle,
        &MenuItem::with_id("exit", tr!("help.stop"), true, None),
    ])?;
    Ok(menu)
}

fn open_url(runtime: &runtime::Handle, url: String) {
    runtime.spawn_blocking(move || {
        if let Err(error) = webbrowser::open(&url) {
            tracing::warn!(%error, "could not open the default browser");
        }
    });
}

impl Tray {
    fn new(controls: Controls, events: &Events, runtime: &runtime::Handle) -> Result<Self> {
        let toggle = MenuItem::with_id("forwarding", tr!("tray.resume"), true, None);
        let menu = build_menu(&toggle, &[])?;
        let icon = application_icon()?;
        let builder = TrayIconBuilder::new()
            .with_id("fun.eztools.locall")
            .with_menu(Box::new(menu));
        #[cfg(target_os = "macos")]
        let builder = builder
            .with_icon_templated(icon)
            .with_autosave_name("Locall");
        #[cfg(target_os = "linux")]
        let builder = builder.with_icon(icon).with_title("Locall");
        #[cfg(target_os = "windows")]
        let builder = builder.with_icon(icon);
        let icon = builder.build()?;

        let menu_events = events.clone();
        MenuEvent::set_event_handler(Some(move |event| menu_events.send(Event::Menu(event))));
        let mut states = controls.node.runtime_states();
        let state = states.borrow_and_update().clone();
        let stop = controls.stop.clone();
        let updates = events.clone();
        let node = controls.node.clone();
        runtime.spawn(async move {
            loop {
                let running = *states.borrow() == RuntimeState::Running;
                if running && let Ok(entries) = available_entries(&node).await {
                    let items = entries
                        .map(|views| shortcuts(&views.node, &views.entries))
                        .unwrap_or_default();
                    updates.send(Event::Shortcuts(items));
                }
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(10)), if running => {},
                    changed = states.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        updates.send(Event::ForwardingChanged);
                    }
                }
            }
        });

        let mut tray = Self {
            icon,
            toggle,
            state,
            controls,
            shortcuts: Vec::new(),
            clipboard: None,
        };
        tray.refresh();
        Ok(tray)
    }

    fn refresh(&mut self) {
        let state = self.controls.node.runtime_states().borrow().clone();
        let (label, tooltip, enabled) = match state {
            RuntimeState::Stopped => (tr!("tray.resume"), tr!("tray.paused"), true),
            RuntimeState::Starting => (tr!("tray.starting"), tr!("tray.start"), false),
            RuntimeState::Running => (tr!("tray.pause"), tr!("tray.running"), true),
            RuntimeState::Waiting => (tr!("tray.pause"), tr!("status.waiting"), true),
            RuntimeState::Stopping => (tr!("tray.stopping"), tr!("tray.stop"), false),
            RuntimeState::Failed => (tr!("tray.retry"), tr!("tray.error"), true),
        };
        self.toggle.set_text(label);
        self.toggle.set_enabled(enabled);
        let _ = self.icon.set_tooltip(Some(format!("Locall · {tooltip}")));
        self.state = state;
        if self.state != RuntimeState::Running {
            self.set_shortcuts(Vec::new());
        }
    }

    fn set_shortcuts(&mut self, items: Vec<Shortcut>) {
        if self.shortcuts != items
            && let Ok(menu) = build_menu(&self.toggle, &items)
        {
            self.icon.set_menu(Some(Box::new(menu)));
            self.shortcuts = items;
        }
    }

    fn copy(&mut self, address: String) -> Result<()> {
        // X11 and Wayland need a clipboard owner after the menu closes.
        let clipboard = match &mut self.clipboard {
            Some(clipboard) => clipboard,
            None => self.clipboard.insert(Clipboard::new()?),
        };
        clipboard.set_text(address)?;
        Ok(())
    }

    fn activate(&self, event: MenuEvent, runtime: &runtime::Handle, events: &Events) {
        match event.id().as_ref() {
            "open" => crate::launcher::open_running(runtime, self.controls.data_dir.clone()),
            "forwarding" => {
                let enabled = match self.state {
                    RuntimeState::Running | RuntimeState::Waiting => false,
                    RuntimeState::Stopped | RuntimeState::Failed => true,
                    RuntimeState::Starting | RuntimeState::Stopping => return,
                };
                self.toggle.set_enabled(false);
                let node = self.controls.node.clone();
                let events = events.clone();
                runtime.spawn(async move {
                    if let Err(error) = node.set_keep_running(enabled).await {
                        tracing::warn!(%error, "could not change forwarding from the tray");
                    }
                    events.send(Event::ForwardingChanged);
                });
            }
            "exit" => self.controls.stop.cancel(),
            id if self
                .shortcuts
                .iter()
                .flat_map(|item| &item.actions)
                .any(|(entry, _)| entry == id) =>
            {
                let node = self.controls.node.clone();
                let events = events.clone();
                let id = id.to_owned();
                runtime.spawn(async move {
                    // Port edits and revocations may have happened since the menu was displayed.
                    let Ok(Some(views)) = available_entries(&node).await else {
                        return;
                    };
                    if let Some(view) = views.entries.into_iter().find(|item| item.entry.id == id) {
                        let address = view.entry.listen_addr;
                        if let Some(url) = view.web_url {
                            open_url(&runtime::Handle::current(), url);
                        } else {
                            events.send(Event::Copy(address));
                        }
                    }
                });
            }
            _ => {}
        }
    }
}

fn application_icon() -> Result<Icon> {
    #[cfg(target_os = "macos")]
    let data = include_bytes!("../../../packaging/desktop/tray-template.png");
    #[cfg(not(target_os = "macos"))]
    let data = include_bytes!("../../../packaging/desktop/tray.png");
    let mut png = png::Decoder::new(std::io::Cursor::new(data)).read_info()?;
    let mut rgba = vec![0; png.output_buffer_size().context(tr!("runtime.icon"))?];
    let info = png.next_frame(&mut rgba)?;
    rgba.truncate(info.buffer_size());
    Ok(Icon::from_rgba(rgba, info.width, info.height)?)
}

#[test]
fn tray_reserves_one_slot_per_device_and_service() {
    use serde_json::{from_value, json};

    let state = from_value(json!({
        "device_id": "local", "name": "Local", "runtime": "running", "active_flows": 0,
        "version": env!("CARGO_PKG_VERSION"), "program_rules": true, "network_pending": [], "service_connections": []
    }))
    .unwrap();
    let entry = |peer: &str, service: &str, port: u16, web: bool| {
        from_value(json!({
            "id": port.to_string(), "peer_id": peer, "service_id": service,
            "peer_name": peer, "service_name": service, "endpoint_id": port.to_string(),
            "listen_addr": format!("127.0.0.1:{port}"), "enabled": true,
            "status": "listening", "access": "ready", "primary": true,
            "protocol": "tcp", "discovered": false,
            "web_url": web.then(|| format!("http://127.0.0.1:{port}/"))
        }))
        .unwrap()
    };
    let shortcuts = shortcuts(
        &state,
        &[
            entry("A", "Docs", 8000, false),
            entry("B", "Docs", 9000, false),
            entry("A", "Docs", 8001, true),
            entry("A", "Mail", 8002, false),
            entry("B", "Docs", 9001, false),
        ],
    );
    assert_eq!(shortcuts.len(), 3);
    assert_eq!(shortcuts[0].actions.len(), 1);
    assert_eq!(shortcuts[0].actions[0].0, "8001");
    assert_eq!(shortcuts[2].actions.len(), 2);
    assert!(shortcuts[2].actions[0].1.contains("127.0.0.1:9000"));
    assert!(shortcuts[2].actions[1].1.contains("127.0.0.1:9001"));
}
