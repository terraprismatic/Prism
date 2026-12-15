use prism_netplay::link_test::{self, Metrics};
use prism_netplay::lobby::{Entry, Listing, RoomPlan};
use prism_netplay::rollback::{MAX_DELAY, recommended_delay};
use prism_th19::versus::MatchCheck;
use prism_th19::versus::{BARRIERS, CARDS, DIFFICULTIES, MINUTES, Rules};
use rand::seq::IndexedRandom;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};
use tokio::sync::watch;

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
            style
                .text_styles
                .insert(egui::TextStyle::Small, egui::FontId::proportional(12.5));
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
    connection: Option<Connection>,
    stats: Option<Metrics>,
    checks: [Option<MatchCheck>; 2],
    name: String,
    rules: Rules,
    delay: Option<u8>,
    public: bool,
    directory: Directory,
}

#[derive(Default)]
struct Directory {
    entries: Vec<Entry>,
    pending: Option<Receiver<Result<Vec<Entry>, String>>>,
    checked: Option<Instant>,
    error: Option<String>,
}

struct Connection {
    route: Route,
    name: String,
    ping: Duration,
    rules: Rules,
}

struct RoomWorker {
    role: Role,
    invite: Invite,
    cancel: tokio::sync::oneshot::Sender<()>,
    updates: Receiver<RoomUpdate>,
    delay: watch::Sender<Option<u8>>,
    check: tokio::sync::mpsc::Sender<()>,
}

enum RoomUpdate {
    Connected(Box<Manifest>, Connection),
    Stats(Metrics),
    Checked(usize, MatchCheck),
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
            connection: None,
            stats: None,
            checks: [None; 2],
            name: "Player".into(),
            rules: Rules::default(),
            delay: None,
            public: false,
            directory: Directory::default(),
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
            self.connection = None;
            self.stats = None;
            self.checks = [None; 2];
            self.directory = Directory::default();
        }
    }

    fn start_room(&mut self, role: Role, entry: Option<Entry>, context: &egui::Context) {
        let Some(install) = &self.install else { return };
        let manifest = install.manifest.clone();
        let name = self.name.trim().to_owned();
        let code = entry
            .as_ref()
            .map_or(self.join_code.as_str(), |e| e.code.as_str());
        let invite = if role == Role::Host && (self.public || code.trim().is_empty()) {
            Invite::generate()
        } else {
            match Invite::parse(code) {
                Ok(invite) => invite,
                Err(e) => {
                    self.notice = Some((e.to_string(), true));
                    return;
                }
            }
        };
        let public = if self.public {
            Some(entry.map_or_else(
                || Listing::new(name.clone(), &manifest, self.rules),
                |e| e.listing,
            ))
        } else {
            None
        };
        let rules = public.as_ref().map_or(self.rules, |ad| ad.rules);
        let plan = RoomPlan {
            role,
            invite: invite.clone(),
            name,
            rules,
            public,
        };
        if let Err(e) = plan.validate(&manifest) {
            self.notice = Some((e.to_string(), true));
            return;
        }
        let url = self.room_server.trim().to_owned();
        let context = context.clone();
        let (cancel, mut stop) = tokio::sync::oneshot::channel();
        let (update, updates) = mpsc::channel();
        let (delay, changes) = watch::channel(self.delay);
        let (check, mut requests) = tokio::sync::mpsc::channel(1);
        let folder = self.folder.clone().expect("scanned folder");
        std::thread::spawn(move || {
            let publish = |event| {
                let _ = update.send(event);
                context.request_repaint();
            };
            let runtime = match runtime() {
                Ok(r) => r,
                Err(error) => {
                    publish(RoomUpdate::Closed(error));
                    return;
                }
            };
            runtime.block_on(async {
                let mut room = match rooms::open(&url, plan, &manifest, async {
                    let _ = (&mut stop).await;
                })
                .await
                {
                    Ok(room) => room,
                    Err(error) => {
                        publish(RoomUpdate::Closed(error.to_string()));
                        return;
                    }
                };
                let auto = recommended_delay(room.ping);
                publish(RoomUpdate::Connected(
                    Box::new(room.peer_manifest.clone()),
                    Connection {
                        name: room.peer_name.clone(),
                        ping: room.ping,
                        route: room.route,
                        rules: room.rules,
                    },
                ));
                let socket = room.take_game_socket();
                let test = async {
                    match socket {
                        Some(socket) => {
                            link_test::run(socket, role, auto, changes, |stats| {
                                publish(RoomUpdate::Stats(stats))
                            })
                            .await
                        }
                        None => std::future::pending().await,
                    }
                };
                let monitor = async {
                    let mut liveness = tokio::time::interval(Duration::from_millis(500));
                    loop {
                        tokio::select! {
                            _=liveness.tick()=>if !room.connected() {
                                break "The peer disconnected.".to_string();
                            },
                            Some(())=requests.recv()=>{
                                let path=folder.clone();
                                let exe=manifest.executable;
                                let rules=room.rules;
                                let status=tokio::task::spawn_blocking(move||
                                    prism_netplay::game_process::check_running(&path,exe,rules)
                                ).await.unwrap_or(MatchCheck::Unavailable);
                                if let Err(e)=room.share_check(status).await { break e.to_string(); }
                                publish(RoomUpdate::Checked(0,status));
                            },
                            result=room.peer_check()=>match result {
                                Ok(status)=>publish(RoomUpdate::Checked(1,status)),
                                Err(e)=>break e.to_string(),
                            }
                        }
                    }
                };
                tokio::select! {
                    _=&mut stop=>{},
                    reason=monitor=>publish(RoomUpdate::Closed(reason)),
                    result=test=>if let Err(e)=result {publish(RoomUpdate::Closed(e.to_string()));}
                }
                room.close().await;
            });
        });
        self.notice = None;
        self.peer = None;
        self.directory = Directory::default();
        self.room = Some(RoomWorker {
            role,
            invite,
            cancel,
            updates,
            delay,
            check,
        });
    }

    fn poll_room(&mut self) {
        let Some(room) = &self.room else { return };
        match room.updates.try_recv() {
            Ok(RoomUpdate::Connected(peer, connection)) => {
                self.peer = Some(*peer);
                self.connection = Some(connection);
            }
            Ok(RoomUpdate::Stats(stats)) => self.stats = Some(stats),
            Ok(RoomUpdate::Checked(side, check)) => self.checks[side] = Some(check),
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
                    self.room_panel(ui,context);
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
                ui.label(RichText::new("Preview   /   Online connection tests only. Playable TH19 rollback is still in development.").color(SECONDARY));
            });
        });
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

impl Directory {
    fn refresh(&mut self, url: &str, context: &egui::Context) {
        if let Some(receiver) = &self.pending {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("Room search stopped.".into()),
            };
            self.error = result.as_ref().err().cloned();
            self.entries = result.unwrap_or_default();
            self.pending = None;
            self.checked = Some(Instant::now());
        }
        let cycle = Duration::from_secs(3);
        if let Some(wait) = self.checked.and_then(|t| cycle.checked_sub(t.elapsed())) {
            context.request_repaint_after(wait);
            return;
        }
        if url.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let context = context.clone();
        let url = url.to_owned();
        std::thread::spawn(move || {
            let result = runtime()
                .and_then(|rt| rt.block_on(rooms::browse(&url)).map_err(|e| e.to_string()));
            let _ = tx.send(result);
            context.request_repaint();
        });
    }
}

fn choice(ui: &mut egui::Ui, id: &str, index: &mut u8, labels: &[&str]) {
    egui::ComboBox::from_id_salt(id)
        .width(86.0)
        .selected_text(labels[*index as usize])
        .show_ui(ui, |ui| {
            for (i, label) in labels.iter().enumerate() {
                ui.selectable_value(index, i as u8, *label);
            }
        });
}

fn rule_editor(ui: &mut egui::Ui, rules: &mut Rules) {
    ui.horizontal_wrapped(|ui| {
        choice(ui, "difficulty", &mut rules.difficulty, &DIFFICULTIES);
        ui.label("First to");
        ui.add(egui::DragValue::new(&mut rules.wins).range(1..=3));
        let timer = |m| {
            if m == 0 {
                "No timer".to_string()
            } else {
                format!("{m} min")
            }
        };
        egui::ComboBox::from_id_salt("time")
            .width(90.0)
            .selected_text(timer(rules.minutes))
            .show_ui(ui, |ui| {
                for m in MINUTES {
                    ui.selectable_value(&mut rules.minutes, m, timer(m));
                }
            });
        ui.label("Cards");
        choice(ui, "cards", &mut rules.cards, &CARDS);
    });
    ui.horizontal_wrapped(|ui| {
        for (id, side) in ["P1", "P2"].into_iter().enumerate() {
            ui.strong(side);
            ui.label("Lives");
            ui.add(egui::DragValue::new(&mut rules.lives[id]).range(1..=5));
            ui.label("Barrier");
            choice(ui, side, &mut rules.barriers[id], &BARRIERS);
        }
    });
}

impl Launcher {
    fn room_panel(&mut self, ui: &mut egui::Ui, context: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            if self.room.is_none() {
                ui.selectable_value(&mut self.public, false, "Private room");
                ui.selectable_value(&mut self.public, true, "Public rooms");
            } else {
                ui.heading(if self.public {
                    "Public room"
                } else {
                    "Private room"
                });
            }
            ui.separator();
            ui.label("Input delay");
            let before = self.delay;
            egui::ComboBox::from_id_salt("delay")
                .width(90.0)
                .selected_text(
                    self.delay
                        .map_or_else(|| "Auto".into(), |d| format!("{d} frames")),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.delay, None, "Auto");
                    for d in 0..=MAX_DELAY {
                        ui.selectable_value(&mut self.delay, Some(d), format!("{d} frames"));
                    }
                });
            if before != self.delay
                && let Some(room) = &self.room
            {
                let _ = room.delay.send(self.delay);
            }
        });
        ui.separator();
        if let Some(room) = &self.room {
            if let Some(link) = &self.connection {
                ui.horizontal_wrapped(|ui| {
                    ui.heading(&link.name);
                    ui.colored_label(ACCENT, link.route.label());
                    ui.monospace(format!(
                        "RTT {} ms",
                        self.stats
                            .and_then(|s| s.ping_ms)
                            .unwrap_or(link.ping.as_millis())
                    ));
                });
                ui.label(link.rules.label());
                if self
                    .install
                    .as_ref()
                    .zip(self.peer.as_ref())
                    .is_some_and(|(i, p)| i.manifest.compare(p).is_ok())
                {
                    ui.colored_label(
                        SECONDARY,
                        "19 characters required  /  Live input and movement test",
                    );
                    if let Some(m) = self.stats {
                        ui.horizontal_wrapped(|ui| {
                            ui.monospace(format!(
                                "Rollback {}f peak   Delay {}f   {:.1} Hz   {} waits",
                                m.peak_rollback, m.delay, m.hz, m.waits
                            ));
                        });
                    } else {
                        ui.label(format!(
                            "Synchronizing  /  Recommended delay {}f",
                            recommended_delay(link.ping)
                        ));
                    }
                    if ui.button("Check and share local Versus status").on_hover_text("Read the selected running v1.10c game. Only the result is shared. Check again after changing rounds.").clicked() {
                        let _=room.check.try_send(());
                    }
                    ui.horizontal_wrapped(|ui| {
                        for (label, result) in ["Last local check", "Peer report"]
                            .into_iter()
                            .zip(self.checks)
                        {
                            let color = match result {
                                Some(MatchCheck::Verified) => ACCENT,
                                Some(_) => WARNING,
                                None => SECONDARY,
                            };
                            ui.colored_label(
                                color,
                                format!(
                                    "{} / {}",
                                    label,
                                    result.map_or("Unchecked", MatchCheck::label)
                                ),
                            );
                        }
                    });
                    if ui.button("Export agreed rules").clicked() {
                        save_rules(link.rules);
                    }
                }
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if room.role == Role::Host {
                        "Waiting for an opponent"
                    } else {
                        "Connecting to host"
                    });
                });
                if room.role == Role::Host {
                    ui.label(self.rules.label());
                    if !self.public {
                        ui.horizontal_wrapped(|ui| {
                            ui.monospace(room.invite.as_str());
                            if ui.button("Copy invite").clicked() {
                                context.copy_text(room.invite.as_str().to_owned());
                            }
                        });
                    }
                }
            }
            if ui.button("Leave room").clicked() {
                self.leave_room();
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Player");
            ui.add(
                egui::TextEdit::singleline(&mut self.name)
                    .char_limit(24)
                    .desired_width(122.0),
            );
            ui.label("Server");
            if ui
                .add(egui::TextEdit::singleline(&mut self.room_server).desired_width(292.0))
                .changed()
            {
                self.directory = Directory::default();
            }
        });
        ui.collapsing("Host rules   /   All 19 characters required", |ui| {
            rule_editor(ui, &mut self.rules);
            if ui.button("Export rules for offline test").clicked() {
                save_rules(self.rules);
            }
        });
        ui.colored_label(SECONDARY, self.rules.label());
        let enabled = self.install.is_some() && !self.room_server.trim().is_empty();
        if !self.public {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.join_code)
                        .hint_text("Shared name or invite code")
                        .desired_width(245.0)
                        .char_limit(48),
                );
                if ui
                    .add_enabled(enabled, egui::Button::new("Host room"))
                    .clicked()
                {
                    self.start_room(Role::Host, None, context);
                }
                if ui
                    .add_enabled(
                        enabled && !self.join_code.trim().is_empty(),
                        egui::Button::new("Join room"),
                    )
                    .clicked()
                {
                    self.start_room(Role::Guest, None, context);
                }
            });
            ui.small(
                "Leave the name blank to host with a random code. Guests use the host's rules.",
            );
        } else {
            self.browser(ui, context, enabled);
        }
    }

    fn browser(&mut self, ui: &mut egui::Ui, context: &egui::Context, enabled: bool) {
        let Some(install) = &self.install else {
            ui.label("Choose a game installation to browse compatible rooms.");
            return;
        };
        self.directory.refresh(self.room_server.trim(), context);
        let manifest = &install.manifest;
        let known = enabled && identify(manifest.executable).is_some();
        let mut request = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(known, egui::Button::new("Host public"))
                .clicked()
            {
                request = Some((Role::Host, None));
            }
            let ready = self.directory.checked.is_some() && self.directory.error.is_none();
            if ui
                .add_enabled(known && ready, egui::Button::new("Quick match"))
                .clicked()
            {
                let candidates: Vec<_> = self
                    .directory
                    .entries
                    .iter()
                    .filter(|e| e.listing.rules == self.rules && e.listing.compatible(manifest))
                    .collect();
                request = Some(match candidates.choose(&mut rand::rng()) {
                    Some(entry) => (Role::Guest, Some((*entry).clone())),
                    None => (Role::Host, None),
                });
            }
            if self.directory.pending.is_some() {
                ui.spinner();
            } else if ui.button("Refresh").clicked() {
                self.directory.checked = None;
                context.request_repaint();
            }
            ui.small(format!("{} waiting", self.directory.entries.len()));
        });
        ui.small(
            "Quick match picks a random exact match or lists you publicly. Filled rooms disappear.",
        );
        if let Some(error) = &self.directory.error {
            ui.colored_label(WARNING, error);
        }
        for entry in &self.directory.entries {
            let listing = &entry.listing;
            let ok = listing.compatible(manifest);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.strong(&listing.name);
                ui.label(listing.build());
                ui.colored_label(if ok { ACCENT } else { WARNING }, &listing.balance);
                if ui
                    .add_enabled(
                        ok && enabled,
                        egui::Button::new(if ok { "Join" } else { "Incompatible" }),
                    )
                    .clicked()
                {
                    request = Some((Role::Guest, Some(entry.clone())));
                }
            });
            ui.small(listing.rules.label());
        }
        if let Some((role, entry)) = request {
            self.start_room(role, entry, context);
        }
    }
}

fn save_rules(rules: Rules) {
    if let Some(path) = rfd::FileDialog::new()
        .set_file_name("prism-rules.json")
        .save_file()
        && let Err(error) = fs::write(
            path,
            serde_json::to_vec_pretty(&rules).expect("serializable rules"),
        )
    {
        rfd::MessageDialog::new()
            .set_title("Could not save rules")
            .set_description(error.to_string())
            .show();
    }
}
