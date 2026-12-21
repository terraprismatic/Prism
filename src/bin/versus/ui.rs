use super::*;
use eframe::egui::{self, Color32, Frame, RichText, Ui};
use prism_netplay::compatibility::Fingerprint;
use std::sync::mpsc::{self, Receiver, TryRecvError};

const BG: Color32 = Color32::from_rgb(15, 18, 28);
const PANEL: Color32 = Color32::from_rgb(27, 32, 48);
const MINT: Color32 = Color32::from_rgb(104, 237, 204);
const LILAC: Color32 = Color32::from_rgb(186, 171, 255);
const SUB: Color32 = Color32::from_rgb(176, 186, 211);
const ERROR: Color32 = Color32::from_rgb(255, 182, 144);

pub(super) fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([596., 434.])
            .with_min_inner_size([588., 420.]),
        ..Default::default()
    };
    eframe::run_native(
        "Prism Versus",
        options,
        Box::new(|cc| {
            style(&cc.egui_ctx);
            Ok(Box::new(Launcher::new()))
        }),
    )
}

fn style(ctx: &egui::Context) {
    ctx.style_mut(|s| {
        s.visuals = egui::Visuals::dark();
        s.visuals.panel_fill = BG;
        s.visuals.override_text_color = Some(Color32::from_rgb(239, 242, 251));
        s.visuals.selection.bg_fill = Color32::from_rgb(52, 91, 112);
        s.spacing.item_spacing = egui::vec2(10., 8.);
        s.spacing.button_padding = egui::vec2(14., 8.);
        s.text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(15.));
        s.text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(15.));
    });
}

struct Launcher {
    game: PathBuf,
    edition: String,
    can_copy: bool,
    display: std::result::Result<String, String>,
    delay: Option<u8>,
    paste: String,
    code: Option<String>,
    copied: bool,
    status: String,
    error: bool,
    logs: Option<PathBuf>,
    updates: Option<Receiver<Event>>,
    cancel: Option<oneshot::Sender<()>>,
    playing: bool,
}

fn panel() -> Frame {
    Frame::new().fill(PANEL).corner_radius(12).inner_margin(16)
}

fn action(ui: &mut Ui, label: &str, color: Color32) -> bool {
    ui.add_sized(
        [125., 36.],
        egui::Button::new(RichText::new(label).strong().color(BG))
            .fill(color)
            .corner_radius(8),
    )
    .clicked()
}

impl Launcher {
    fn new() -> Self {
        let mut app = Self {
            game: game_folder(),
            edition: String::new(),
            can_copy: false,
            display: Ok(String::new()),
            delay: None,
            paste: String::new(),
            code: None,
            copied: false,
            status: String::new(),
            error: false,
            logs: None,
            updates: None,
            cancel: None,
            playing: false,
        };
        app.refresh();
        app
    }

    fn refresh(&mut self) {
        let build = fs::read(self.game.join(GAME))
            .ok()
            .and_then(|bytes| identify(Fingerprint(Sha256::digest(bytes).into())));
        self.can_copy = build
            .as_ref()
            .is_some_and(|b| b.edition == "Standalone" && b.version == "v1.10c");
        self.edition = build
            .map(|build| format!("{} {}", build.edition, build.version))
            .unwrap_or_else(|| "Select TH19 v1.10c".into());
        self.display = display::Display::read(false)
            .map(|d| d.to_string())
            .map_err(|e| e.to_string());
        self.status.clear();
        self.error = false;
    }

    fn select_game(&mut self, dir: PathBuf) {
        self.game = dir;
        self.refresh();
        if let Ok(root) = directory() {
            let _ = fs::write(
                root.join("game-folder.txt"),
                self.game.to_string_lossy().as_bytes(),
            );
        }
    }

    fn copy_game(&mut self, parent: PathBuf) {
        let (tx, rx) = mpsc::channel();
        self.updates = Some(rx);
        self.status = "Creating a separate 4 GB game copy...".into();
        self.error = false;
        let game = self.game.clone();
        tokio::task::spawn_blocking(move || {
            let result = memory::create_copy(&game, &parent).map_err(|e| e.to_string());
            let _ = tx.send(Event::GameCopy(result));
        });
    }

    fn start(&mut self, mode: Mode) {
        if self.updates.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (cancel, stop) = oneshot::channel();
        self.cancel = Some(cancel);
        self.updates = Some(rx);
        self.status = "Checking the installation".into();
        self.copied = false;
        self.logs = None;
        self.error = false;
        self.paste.clear();
        let game = self.game.clone();
        tokio::spawn(async move {
            // GGRS keeps thread-local state. Keep the whole round on one
            // worker and let the runtime drive WebRTC in the background.
            let updates = tx.clone();
            let worker = tokio::task::spawn_blocking(move || {
                tokio::runtime::Handle::current().block_on(execute(game, mode, updates, stop))
            });
            let result = match worker.await {
                Ok(result) => result.map_err(|e| e.to_string()),
                Err(_) => Err("The trial stopped unexpectedly. Check the latest logs.".into()),
            };
            let _ = tx.send(Event::Done(result));
        });
    }

    fn poll(&mut self) {
        while let Some(rx) = &self.updates {
            let event = match rx.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(_) => Event::Done(Err("The trial stopped unexpectedly.".into())),
            };
            match event {
                Event::GameCopy(result) => {
                    self.updates = None;
                    match result {
                        Ok(path) => {
                            self.select_game(path);
                            self.status =
                                "4 GB copy selected. Your original game is unchanged.".into();
                        }
                        Err(e) => {
                            self.error = true;
                            self.status = format!("Could not create 4 GB copy. {e}");
                        }
                    }
                }
                Event::Logs(path) => self.logs = Some(path),
                Event::Code(code) => self.code = Some(code),
                Event::Status(text) => {
                    self.status = text;
                    self.code = None;
                }
                Event::Starting => {
                    self.playing = true;
                    self.cancel = None;
                }
                Event::Done(result) => {
                    self.updates = None;
                    self.cancel = None;
                    self.playing = false;
                    self.code = None;
                    self.error = !result.as_ref().is_ok_and(|n| n.mismatches == 0);
                    self.status = match result {
                        Ok(n) => format!("Match complete. {n}"),
                        Err(e) => e,
                    };
                }
            }
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(&self.edition).strong()).on_hover_text(self.game.display().to_string());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Game folder").clicked()
                    && let Some(dir)=rfd::FileDialog::new().set_title("Select the folder containing th19.exe").pick_folder() {
                    if dir.join(GAME).is_file() {
                        self.select_game(dir);
                    } else {
                        self.error=true;
                        self.status="That folder doesn't contain th19.exe.".into();
                    }
                }
                if self.can_copy && ui.button("4 GB copy")
                    .on_hover_text("Create a separate standalone game with more address space. Uses about 675 MB of disk space.")
                    .clicked()
                    && let Some(parent) = rfd::FileDialog::new()
                        .set_title("Choose where to create a new TH19-4GB folder (675 MB)")
                        .pick_folder()
                {
                    self.copy_game(parent);
                }
                if ui.button("Display").on_hover_text("Open TH19 settings. Turn off Ask each startup time and set frame skip to 0.").clicked() {
                    match display::configure(&self.game) {
                        Ok(())=>self.refresh(),
                        Err(e)=> {self.error=true; self.status=e.to_string();}
                    }
                }
            });
        });
        match &self.display {
            Ok(text) => ui.colored_label(SUB, text),
            Err(e) => ui.colored_label(ERROR, e),
        };
    }

    fn home(&mut self, ui: &mut Ui) {
        panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_height(36.);
                ui.label(RichText::new("P1    Host").color(MINT).strong().size(17.));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if action(ui, "Host room", MINT) {
                        self.start(Mode::Host(self.delay));
                    }
                    egui::ComboBox::from_id_salt("delay")
                        .width(78.)
                        .selected_text(self.delay.map_or("Auto".into(), |n| n.to_string()))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.delay, None, "Auto");
                            for d in 0..=9 {
                                ui.selectable_value(&mut self.delay, Some(d), d.to_string());
                            }
                        });
                    ui.colored_label(SUB, "Delay");
                });
            });
            ui.add_space(3.);
            ui.separator();
            ui.add_space(3.);
            ui.horizontal(|ui| {
                ui.set_height(36.);
                ui.label(RichText::new("P2    Guest").color(LILAC).strong().size(17.));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let join = action(ui, "Join room", LILAC);
                    let input = ui.add_sized(
                        [ui.available_width(), 36.],
                        egui::TextEdit::singleline(&mut self.paste)
                            .hint_text("Room code")
                            .char_limit(96)
                            .vertical_align(egui::Align::Center),
                    );
                    if join || (input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        if self.paste.trim().is_empty() {
                            input.request_focus();
                            self.error = true;
                            self.status = "Paste the code from your friend first.".into();
                        } else {
                            self.start(Mode::Join(self.paste.trim().to_owned()));
                        }
                    }
                });
            });
        });
        ui.add_space(4.);
        self.settings(ui);
    }

    fn active(&mut self, ui: &mut Ui) {
        panel().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(112.);
            if let Some(code) = &self.code {
                ui.label(
                    RichText::new("Send this code privately to your friend")
                        .strong()
                        .size(18.),
                );
                ui.horizontal(|ui| {
                    ui.label(RichText::new(code).monospace().size(16.).color(MINT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if action(ui, if self.copied { "Copied!" } else { "Copy code" }, MINT) {
                            ui.ctx().copy_text(code.clone());
                            self.copied = true;
                        }
                    });
                });
                ui.colored_label(
                    SUB,
                    "Waiting for your friend. This code expires in 15 minutes.",
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(&self.status).strong());
                });
                if self.playing {
                    ui.colored_label(
                        MINT,
                        "In TH19, use arrows for any character and focus + left/right for any card.",
                    );
                    ui.colored_label(
                        SUB,
                        "Shot confirms. Wait for GO! Both players use P1 controls.",
                    );
                }
            }
        });
        if self.cancel.is_some()
            && ui.button("Cancel").clicked()
            && let Some(cancel) = self.cancel.take()
        {
            let _ = cancel.send(());
            self.code = None;
            self.status = "Closing room".into();
        }
    }
}

impl eframe::App for Launcher {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.draw(ctx);
    }
}

impl Launcher {
    fn draw(&mut self, ctx: &egui::Context) {
        self.poll();
        let active = self.updates.is_some();
        if active {
            ctx.request_repaint_after(Duration::from_millis(if self.playing { 500 } else { 100 }));
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if let Some(cancel) = self.cancel.take() {
                    let _ = cancel.send(());
                }
            }
        }
        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(24)).show(ctx,|ui|{
            egui::ScrollArea::vertical().show(ui,|ui| {
                ui.horizontal(|ui|{
                    let (rect,_) = ui.allocate_exact_size(egui::vec2(34.,30.),egui::Sense::hover());
                    let mid=rect.center_top();
                    for (point,color) in [(rect.left_bottom(),MINT),(rect.right_bottom(),LILAC)] {
                        ui.painter().add(egui::Shape::convex_polygon(vec![mid,point,rect.center_bottom()-egui::vec2(0.,6.)],color,egui::Stroke::NONE));
                    }
                    ui.label(RichText::new("Prism Versus").size(26.).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{
                        ui.label(RichText::new("TH19   /   PRIVATE TRIAL").color(SUB).size(12.).strong());
                    });
                });
                ui.colored_label(SUB,"Lunatic     /     300 seconds     /     2 lives     /     First to 2 wins");
                ui.add_space(8.);
                if active {self.active(ui);} else {self.home(ui);}
                ui.add_space(6.);
                ui.separator();
                if !active && !self.status.is_empty() {
                    ui.colored_label(if self.error {ERROR} else {MINT},&self.status);
                } else if !active {
                    ui.colored_label(SUB,"All characters and cards (experimental). Both players use P1 controls.");
                }
                if let Some(path)=&self.logs {
                    if ui.button("Open logs").clicked() {
                        let _=Command::new("explorer.exe").arg("/select,").arg(path).spawn();
                    }
                } else {
                    let info = if env::var_os("PRISM_SIGNAL_URL").is_some() {
                        "Using your configured Prism room server."
                    } else {
                        "Room setup uses Magic Wormhole. Direct play shares network addresses with your opponent."
                    };
                    ui.label(RichText::new(info).size(12.).color(SUB));
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        app: &mut Launcher,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(596., 434.),
            )),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| app.draw(ctx))
    }

    fn click(app: &mut Launcher, ctx: &egui::Context, x: f32, y: f32) -> egui::FullOutput {
        let pos = egui::pos2(x, y);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(app, ctx, vec![]);
        frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(app, ctx, vec![button(false)])
    }

    #[test]
    fn host_code_copies_as_plain_text_and_is_removed_on_error() {
        let ctx = egui::Context::default();
        style(&ctx);
        let mut app = Launcher::new();
        let (events, rx) = mpsc::channel();
        app.updates = Some(rx);
        let code = "ABCDEFGHIJKL234567ABCDEFGHIJK";
        events.send(Event::Code(code.into())).unwrap();
        let out = click(&mut app, &ctx, 490., 157.);
        assert!(
            out.platform_output
                .commands
                .iter()
                .any(|c| matches!(c,egui::OutputCommand::CopyText(text) if text==code))
        );
        events
            .send(Event::Done(Err("Check failed".into())))
            .unwrap();
        frame(&mut app, &ctx, vec![]);
        assert!(app.error && app.code.is_none() && app.updates.is_none());
        assert_eq!(app.status, "Check failed");
        click(&mut app, &ctx, 325., 199.);
        frame(&mut app, &ctx, vec![egui::Event::Paste(code.into())]);
        assert_eq!(app.paste, code);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "needs packaged DLLs, TH19 and live room service"]
    async fn host_cancel_and_rejected_join_leave_diagnostics() {
        let ctx = egui::Context::default();
        style(&ctx);
        let mut app = Launcher::new();
        click(&mut app, &ctx, 490., 130.);
        assert!(app.updates.is_some());
        for _ in 0..240 {
            app.poll();
            if app.code.is_some() || app.error {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let code = app.code.clone().expect(&app.status);
        app.cancel.take().unwrap().send(()).unwrap();
        for _ in 0..80 {
            app.poll();
            if app.updates.is_none() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let log = fs::read_to_string(app.logs.as_ref().unwrap()).unwrap();
        assert!(log.contains("Waiting for your friend") && !log.contains(&code));
        click(&mut app, &ctx, 325., 199.);
        frame(&mut app, &ctx, vec![egui::Event::Paste("typo".into())]);
        click(&mut app, &ctx, 490., 199.);
        assert!(app.updates.is_some());
        for _ in 0..160 {
            app.poll();
            if app.updates.is_none() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let log = fs::read_to_string(app.logs.as_ref().unwrap()).unwrap();
        assert!(app.error && log.contains("Paste the complete code") && !log.contains("typo"));
    }
}
