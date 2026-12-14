use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, Color32, Frame, Margin, RichText, Stroke, Vec2};
use prism_netplay::compatibility::{Manifest, identify};
use prism_netplay::installation::{Installation, Profile, profiles};
use prism_netplay::rooms::{self, Invite, Role, Route};

const ACCENT: Color32 = Color32::from_rgb(163, 225, 202);
const SECONDARY: Color32 = Color32::from_rgb(161, 174, 188);
const PANEL: Color32 = Color32::from_rgb(26, 33, 43);
const BORDER: Color32 = Color32::from_rgb(53, 64, 77);
const WARNING: Color32 = Color32::from_rgb(250, 200, 128);

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([790.0, 650.0])
            .with_min_inner_size([610.0, 510.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Prism",
        options,
        Box::new(|creation| {
            let mut style = (*creation.egui_ctx.style()).clone();
            style.visuals = egui::Visuals::dark();
            style.visuals.panel_fill = Color32::from_rgb(17, 22, 30);
            style.visuals.selection.bg_fill = Color32::from_rgb(40, 92, 80);
            style.spacing.item_spacing = Vec2::new(10.0, 8.0);
            style.spacing.button_padding = Vec2::new(12.0, 7.0);
            creation.egui_ctx.set_style(style);
            Ok(Box::new(Launcher::default()))
        }),
    )
}

struct Launcher {
    folder: Option<PathBuf>,
    profiles: Vec<Profile>,
    selected: usize,
    install: Option<Installation>,
    peer: Option<Manifest>,
    scan: Option<Receiver<Result<Installation, String>>>,
    notice: Option<(String, bool)>,
    room_server: String,
    join_code: String,
    room: Option<RoomWorker>,
    route: Option<Route>,
}

struct RoomWorker {
    role: Role,
    invite: Invite,
    cancel: tokio::sync::oneshot::Sender<()>,
    updates: Receiver<RoomUpdate>,
}

enum RoomUpdate {
    Connected { peer: Manifest, route: Route },
    Closed(String),
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            folder: None,
            profiles: vec![Profile::Stock],
            selected: 0,
            install: None,
            peer: None,
            scan: None,
            notice: None,
            room_server: std::env::var("PRISM_SIGNAL_URL")
                .unwrap_or_else(|_| rooms::DEFAULT_SIGNAL_URL.to_owned()),
            join_code: String::new(),
            room: None,
            route: None,
        }
    }
}

impl Launcher {
    fn choose_folder(&mut self, context: &egui::Context) {
        let Some(folder) = rfd::FileDialog::new()
            .set_title("Select the folder containing th19.exe")
            .pick_folder()
        else {
            return;
        };
        match profiles(&folder) {
            Ok(found) => {
                self.profiles = found;
                self.selected = 0;
                self.folder = Some(folder);
                self.start_scan(context);
            }
            Err(error) => self.notice = Some((error.to_string(), true)),
        }
    }

    fn start_scan(&mut self, context: &egui::Context) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        self.install = None;
        self.notice = None;
        self.leave_room();
        let profile = self.profiles[self.selected].clone();
        let (send, receive) = mpsc::channel();
        let context = context.clone();
        std::thread::spawn(move || {
            let _ =
                send.send(Installation::scan(&folder, profile).map_err(|error| error.to_string()));
            context.request_repaint();
        });
        self.scan = Some(receive);
    }

    fn poll_scan(&mut self) {
        if let Some(receive) = &self.scan {
            match receive.try_recv() {
                Ok(Ok(install)) => self.install = Some(install),
                Ok(Err(message)) => self.notice = Some((message, true)),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.notice = Some(("The scan stopped unexpectedly.".to_owned(), true))
                }
            }
            self.scan = None;
        }
    }

    fn load_peer(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Prism manifest", &["json"])
            .pick_file()
        else {
            return;
        };
        let result = (|| -> Result<Manifest, Box<dyn std::error::Error>> {
            let file = fs::File::open(path)?;
            if file.metadata()?.len() > 64 * 1024 {
                return Err("The selected file is too large for a Prism manifest.".into());
            }
            Ok(serde_json::from_reader(file)?)
        })();
        self.peer = None;
        self.notice = None;
        match result {
            Ok(peer) => self.peer = Some(peer),
            Err(error) => self.notice = Some((error.to_string(), true)),
        }
    }

    fn save_manifest(&mut self) {
        let Some(install) = &self.install else { return };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("prism-install.json")
            .add_filter("Prism manifest", &["json"])
            .save_file()
        else {
            return;
        };
        let result = serde_json::to_vec_pretty(&install.manifest)
            .map_err(|error| error.to_string())
            .and_then(|contents| fs::write(path, contents).map_err(|error| error.to_string()));
        self.notice = Some(match result {
            Ok(()) => ("Manifest saved.".to_owned(), false),
            Err(message) => (message, true),
        });
    }

    fn leave_room(&mut self) {
        if let Some(room) = self.room.take() {
            let _ = room.cancel.send(());
            self.peer = None;
            self.route = None;
        }
    }

    fn start_room(&mut self, role: Role, context: &egui::Context) {
        let Some(install) = &self.install else { return };
        let invite = match role {
            Role::Host => Invite::generate(),
            Role::Guest => match Invite::parse(&self.join_code) {
                Ok(code) => code,
                Err(error) => {
                    self.notice = Some((error.to_string(), true));
                    return;
                }
            },
        };
        let url = self.room_server.trim().to_owned();
        let manifest = install.manifest.clone();
        let context = context.clone();
        let (cancel, mut stop) = tokio::sync::oneshot::channel();
        let (update, updates) = mpsc::channel();
        let worker_invite = invite.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let runtime = match runtime {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = update.send(RoomUpdate::Closed(error.to_string()));
                    context.request_repaint();
                    return;
                }
            };
            runtime.block_on(async {
                let room = match rooms::connect_until(&url, worker_invite, role, &manifest, async {
                    let _ = (&mut stop).await;
                })
                .await
                {
                    Ok(room) => room,
                    Err(error) => {
                        let _ = update.send(RoomUpdate::Closed(error.to_string()));
                        context.request_repaint();
                        return;
                    }
                };
                let _ = update.send(RoomUpdate::Connected {
                    peer: room.peer_manifest.clone(),
                    route: room.route,
                });
                context.request_repaint();
                while room.connected() {
                    tokio::select! {
                        _ = &mut stop => { room.close().await; return; }
                        _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
                    }
                }
                room.close().await;
                let _ = update.send(RoomUpdate::Closed("The peer disconnected.".to_owned()));
                context.request_repaint();
            });
        });
        self.notice = None;
        self.peer = None;
        self.route = None;
        self.room = Some(RoomWorker {
            role,
            invite,
            cancel,
            updates,
        });
    }

    fn poll_room(&mut self) {
        let Some(room) = &self.room else { return };
        match room.updates.try_recv() {
            Ok(RoomUpdate::Connected { peer, route }) => {
                self.peer = Some(peer);
                self.route = Some(route);
            }
            Ok(RoomUpdate::Closed(message)) => {
                self.leave_room();
                self.notice = Some((message, true));
            }
            Err(TryRecvError::Disconnected) => {
                self.leave_room();
                self.notice = Some(("The room closed.".to_owned(), true));
            }
            Err(TryRecvError::Empty) => {}
        }
    }
}

fn card() -> Frame {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(18))
}

fn identity(ui: &mut egui::Ui, manifest: &Manifest) {
    ui.label(RichText::new(manifest.build_label()).strong().size(16.0));
    ui.label(RichText::new(manifest.balance_label()).color(ACCENT));
}

impl eframe::App for Launcher {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_scan();
        self.poll_room();
        egui::CentralPanel::default().frame(Frame::new().fill(context.style().visuals.panel_fill).inner_margin(Margin::same(26))).show(context, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(RichText::new("Prism").size(34.0).strong().color(ACCENT));
                ui.label(RichText::new("Touhou 19 · Unfinished Dream of All Living Ghost").size(15.0).color(SECONDARY));
                ui.add_space(16.0);
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.heading("Game installation");
                    ui.horizontal(|ui| {
                        if ui.button("Choose folder").clicked() {
                            self.choose_folder(context);
                        }
                        if let Some(folder) = &self.folder {
                            ui.add(egui::Label::new(RichText::new(folder.display().to_string()).color(SECONDARY)).truncate());
                        } else {
                            ui.label(RichText::new("Select the folder containing th19.exe").color(SECONDARY));
                        }
                    });
                    let old = self.selected;
                    ui.horizontal(|ui| {
                        ui.label("Patch profile");
                        egui::ComboBox::from_id_salt("profile").selected_text(self.profiles[self.selected].label()).show_ui(ui, |ui| {
                            for (index, profile) in self.profiles.iter().enumerate() {
                                ui.selectable_value(&mut self.selected, index, profile.label());
                            }
                        });
                        if ui.add_enabled(self.folder.is_some() && self.scan.is_none(), egui::Button::new("Rescan")).clicked() {
                            self.start_scan(context);
                        }
                    });
                    if old != self.selected {
                        self.start_scan(context);
                    }
                    if self.scan.is_some() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Checking executable, game archives, and patches…");
                        });
                    }
                    if let Some(install) = &self.install {
                        identity(ui, &install.manifest);
                        if identify(install.manifest.executable).is_none() {
                            ui.colored_label(WARNING, "This executable is unrecognized.");
                        }
                        if install.has_local_d3d9 {
                            ui.label(RichText::new("Detected a local Direct3D loader. Prism uses an isolated game copy.").color(SECONDARY));
                        }
                    }
                });
                ui.add_space(8.0);
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.heading("Private room");
                    if let Some(room) = &self.room {
                        let label = match self.route {
                            Some(route) => route.label(),
                            None if room.role == Role::Host => "Waiting for your opponent…",
                            None => "Connecting…",
                        };
                        ui.horizontal(|ui| {
                            if self.route.is_none() { ui.spinner(); }
                            ui.colored_label(ACCENT, label);
                        });
                        if room.role == Role::Host {
                            ui.horizontal(|ui| {
                                ui.monospace(room.invite.as_str());
                                if ui.button("Copy code").clicked() { ui.ctx().copy_text(room.invite.as_str().to_owned()); }
                            });
                        }
                        if ui.button("Leave room").clicked() { self.leave_room(); }
                    } else {
                        ui.label("Signaling server");
                        ui.add(egui::TextEdit::singleline(&mut self.room_server).desired_width(510.0));
                        let can_connect = self.install.is_some() && !self.room_server.trim().is_empty();
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(can_connect, egui::Button::new("Host room")).clicked() {
                                self.start_room(Role::Host, context);
                            }
                            ui.add(egui::TextEdit::singleline(&mut self.join_code).hint_text("Room code").desired_width(230.0).char_limit(64));
                            if ui.add_enabled(can_connect && !self.join_code.trim().is_empty(), egui::Button::new("Join room")).clicked() {
                                self.start_room(Role::Guest, context);
                            }
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.add_enabled(self.install.is_some(), egui::Button::new("Export my manifest")).clicked() {
                            self.save_manifest();
                        }
                        if ui.add_enabled(self.room.is_none(), egui::Button::new("Open peer manifest")).clicked() {
                            self.load_peer();
                        }
                    });
                    if let Some(peer) = &self.peer {
                        identity(ui, peer);
                        if let Some(install) = &self.install {
                            match install.manifest.compare(peer) {
                                Ok(()) => ui.colored_label(ACCENT, "Installation fingerprints match."),
                                Err(error) => ui.colored_label(WARNING, error.to_string()),
                            };
                        }
                    }
                });
                if let Some((notice, warning)) = &self.notice {
                    ui.colored_label(if *warning { WARNING } else { ACCENT }, notice);
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Development build · Online play requires a verified Touhou 19 rollback adapter.").color(SECONDARY));
            });
        });
    }
}
