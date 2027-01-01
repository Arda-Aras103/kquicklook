use crate::actions;
use crate::markdown;
use crate::navigation;
use crate::preview::media::{format_duration, VideoPlayer};
use crate::preview::{FileMetadata, PreviewContent, PreviewLoader};
use eframe::egui::{self, Color32, Key, RichText, Stroke, TextureHandle, Vec2};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

pub enum IpcCommand {
    Toggle,
    Open(PathBuf),
}

pub struct QuickLookApp {
    ctx: egui::Context,
    current_path: PathBuf,
    siblings: Vec<PathBuf>,
    sibling_index: usize,
    metadata: FileMetadata,
    preview: PreviewContent,
    texture: Option<TextureHandle>,
    /// Animation frames (GPU texture, delay ms) and playback start time
    anim: Vec<(TextureHandle, u32)>,
    anim_start: std::time::Instant,
    /// Real-time streaming video + audio player
    video_player: Option<VideoPlayer>,
    /// Code view layout is computed once and cached rather than rebuilt every frame.
    code_galley: Option<Arc<egui::Galley>>,
    zoom: f32,
    markdown_raw: bool,
    pdf_page: usize,
    ipc_rx: Receiver<IpcCommand>,
    theme_initialized: bool,
    /// Previews load asynchronously in the background so the UI never freezes.
    loading: bool,
    load_gen: u64,
    load_tx: Sender<(u64, PreviewContent)>,
    load_rx: Receiver<(u64, PreviewContent)>,
    status_toast: Option<(String, Color32, std::time::Instant)>,
    summary_open: bool,
    summary_loading: bool,
    summary_text: Option<Result<String, String>>,
    summary_gen: u64,
    summary_tx: Sender<(u64, Result<String, String>)>,
    summary_rx: Receiver<(u64, Result<String, String>)>,
}

impl QuickLookApp {
    pub fn new(ctx: egui::Context, path: PathBuf, ipc_rx: Receiver<IpcCommand>) -> Self {
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        let (siblings, sibling_index) = navigation::scan_siblings(&canonical);
        let metadata = FileMetadata::from_path(&canonical);
        let (load_tx, load_rx) = mpsc::channel();
        let (summary_tx, summary_rx) = mpsc::channel();

        let mut app = Self {
            ctx,
            current_path: canonical,
            siblings,
            sibling_index,
            metadata,
            preview: PreviewContent::Unsupported {
                reason: String::new(),
                hex_preview: String::new(),
            },
            texture: None,
            anim: Vec::new(),
            anim_start: std::time::Instant::now(),
            video_player: None,
            code_galley: None,
            zoom: 1.0,
            markdown_raw: false,
            pdf_page: 1,
            ipc_rx,
            theme_initialized: false,
            loading: false,
            load_gen: 0,
            load_tx,
            load_rx,
            status_toast: None,
            summary_open: false,
            summary_loading: false,
            summary_text: None,
            summary_gen: 0,
            summary_tx,
            summary_rx,
        };
        app.start_load(1);
        app
    }

    /// Prepares the preview on a background thread. Stale results from rapid navigation
    /// are discarded using the `load_gen` generation counter.
    fn start_load(&mut self, pdf_page: usize) {
        self.load_gen += 1;
        self.loading = true;
        let gen = self.load_gen;
        let tx = self.load_tx.clone();
        let ctx = self.ctx.clone();
        let path = self.current_path.clone();
        thread::spawn(move || {
            let content = PreviewLoader::load(&path, pdf_page);
            let _ = tx.send((gen, content));
            ctx.request_repaint();
        });
    }

    fn poll_loader(&mut self) {
        while let Ok((gen, content)) = self.load_rx.try_recv() {
            if gen == self.load_gen {
                self.video_player = None;
                if let PreviewContent::Media {
                    is_video,
                    duration_secs,
                    video_dims,
                    ..
                } = &content
                {
                    self.video_player = Some(VideoPlayer::new(
                        self.current_path.clone(),
                        *is_video,
                        *duration_secs,
                        *video_dims,
                        self.ctx.clone(),
                    ));
                }
                self.preview = content;
                self.texture = None;
                self.anim.clear();
                self.code_galley = None;
                self.loading = false;
            }
        }
    }

    /// Uploads pixel data to the GPU and immediately frees the RAM copy
    /// (prevents keeping two copies of the same image in both RAM and VRAM).
    fn upload_texture(&mut self) {
        if let Some(player) = &mut self.video_player {
            if let Some(frame_rgba) = player.poll_frame() {
                if !frame_rgba.is_empty() {
                    let img = egui::ColorImage::from_rgba_unmultiplied(
                        [player.width, player.height],
                        &frame_rgba,
                    );
                    if let Some(tex) = &mut self.texture {
                        tex.set(img, egui::TextureOptions::LINEAR);
                    } else {
                        self.texture = Some(self.ctx.load_texture(
                            "video_frame",
                            img,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
            }
        }

        if self.texture.is_some() {
            return;
        }
        if let PreviewContent::Animation {
            frames,
            width,
            height,
            ..
        } = &mut self.preview
        {
            let (w, h) = (*width, *height);
            for (i, (rgba, delay)) in std::mem::take(frames).into_iter().enumerate() {
                let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                let tex =
                    self.ctx
                        .load_texture(format!("anim{i}"), img, egui::TextureOptions::LINEAR);
                self.anim.push((tex, delay));
            }
            self.texture = self.anim.first().map(|(t, _)| t.clone());
            self.anim_start = std::time::Instant::now();
            return;
        }
        let data = match &mut self.preview {
            PreviewContent::Image {
                rgba,
                width,
                height,
                ..
            } => Some((std::mem::take(rgba), *width, *height)),
            PreviewContent::Pdf { page_image, .. } => page_image.take(),
            PreviewContent::Media { thumbnail, .. } => thumbnail.take(),
            _ => None,
        };
        if let Some((rgba, w, h)) = data {
            if !rgba.is_empty() {
                let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                self.texture =
                    Some(self.ctx.load_texture("preview", img, egui::TextureOptions::LINEAR));
            }
        }
    }

    fn switch_to_path(&mut self, path: PathBuf) {
        // Stop any running video stream and drop previous texture handle
        self.video_player = None;
        self.texture = None;
        self.anim.clear();
        self.code_galley = None;
        self.zoom = 1.0;
        self.pdf_page = 1;

        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        if canonical.parent() != self.current_path.parent()
            || !self.siblings.contains(&canonical)
        {
            let (siblings, idx) = navigation::scan_siblings(&canonical);
            self.siblings = siblings;
            self.sibling_index = idx;
        } else if let Some(idx) = self.siblings.iter().position(|p| p == &canonical) {
            self.sibling_index = idx;
        }

        self.metadata = FileMetadata::from_path(&canonical);
        self.current_path = canonical;
        self.summary_gen += 1;
        self.summary_open = false;
        self.summary_loading = false;
        self.summary_text = None;
        self.start_load(1);
    }

    fn send_to_inbox(&mut self) {
        let inbox = actions::resolve_inbox_path();
        match actions::append_to_inbox(&self.current_path, &inbox) {
            Ok(msg) => {
                self.status_toast = Some((
                    msg,
                    Color32::from_rgb(158, 206, 106),
                    std::time::Instant::now(),
                ));
            }
            Err(err) => {
                self.status_toast = Some((
                    format!("Inbox error: {err}"),
                    Color32::from_rgb(247, 118, 142),
                    std::time::Instant::now(),
                ));
            }
        }
    }

    fn trigger_summary(&mut self) {
        if self.summary_open && !self.summary_loading {
            self.summary_open = false;
            return;
        }
        self.summary_open = true;
        if self.summary_loading || self.summary_text.is_some() {
            return;
        }
        self.summary_gen += 1;
        self.summary_loading = true;
        let gen = self.summary_gen;
        let tx = self.summary_tx.clone();
        let ctx = self.ctx.clone();
        let path = self.current_path.clone();
        thread::spawn(move || {
            let res = actions::summarize_with_gemini(&path);
            let _ = tx.send((gen, res));
            ctx.request_repaint();
        });
    }

    fn poll_summary(&mut self) {
        while let Ok((gen, res)) = self.summary_rx.try_recv() {
            if gen == self.summary_gen {
                self.summary_text = Some(res);
                self.summary_loading = false;
            }
        }
    }

    fn navigate_sibling(&mut self, delta: isize) {
        let Some(next) = navigation::step_index(self.sibling_index, self.siblings.len(), delta)
        else {
            return;
        };
        if let Some(target) = self.siblings.get(next).cloned() {
            self.sibling_index = next;
            self.switch_to_path(target);
        }
    }

    fn change_pdf_page(&mut self, new_page: usize) {
        self.pdf_page = new_page.max(1);
        self.start_load(self.pdf_page);
    }

    fn close_window(&mut self, ctx: &egui::Context) {
        self.video_player = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn open_with_default_app(&mut self, ctx: &egui::Context) {
        self.video_player = None;
        let _ = Command::new("xdg-open").arg(&self.current_path).spawn();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn configure_breeze_style(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();
        // Match Tokyo Night color palette
        visuals.panel_fill = Color32::from_rgba_unmultiplied(26, 27, 38, 248);
        visuals.window_fill = Color32::from_rgba_unmultiplied(26, 27, 38, 248);
        visuals.extreme_bg_color = Color32::from_rgb(22, 22, 30);
        visuals.faint_bg_color = Color32::from_rgb(31, 35, 53);
        visuals.override_text_color = Some(Color32::from_rgb(192, 202, 245));
        visuals.selection.bg_fill = Color32::from_rgb(40, 52, 87);
        visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(122, 162, 247));
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(22, 22, 30);
        visuals.widgets.noninteractive.bg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(47, 53, 73));
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(36, 40, 59);
        visuals.widgets.inactive.bg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(59, 66, 97));
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(40, 52, 87);
        visuals.widgets.hovered.bg_stroke =
            Stroke::new(1.0_f32, Color32::from_rgb(122, 162, 247));
        visuals.widgets.active.bg_fill = Color32::from_rgb(51, 70, 124);
        ctx.set_visuals(visuals);
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let mut close_requested = false;
        let mut open_external = false;
        let mut nav_delta: isize = 0;
        let mut zoom_delta: f32 = 0.0;
        let mut toggle_pause = false;
        let mut toggle_mute = false;
        let mut inbox_requested = false;
        let mut summary_requested = false;

        ctx.input(|i| {
            if i.key_pressed(Key::Space) || i.key_pressed(Key::Escape) || i.key_pressed(Key::Q) {
                close_requested = true;
            }
            if i.key_pressed(Key::Enter) {
                open_external = true;
            }
            if i.key_pressed(Key::ArrowLeft) {
                nav_delta = -1;
            }
            if i.key_pressed(Key::ArrowRight) {
                nav_delta = 1;
            }
            if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                zoom_delta = 0.25;
            }
            if i.key_pressed(Key::Minus) {
                zoom_delta = -0.25;
            }
            if i.key_pressed(Key::K) || i.key_pressed(Key::P) {
                toggle_pause = true;
            }
            if i.key_pressed(Key::M) {
                toggle_mute = true;
            }
            if i.key_pressed(Key::I) {
                inbox_requested = true;
            }
            if i.key_pressed(Key::S) {
                summary_requested = true;
            }
        });

        if close_requested {
            self.close_window(ctx);
            return;
        }
        if open_external {
            self.open_with_default_app(ctx);
            return;
        }
        if inbox_requested {
            self.send_to_inbox();
        }
        if summary_requested {
            self.trigger_summary();
        }
        if toggle_pause {
            if let Some(player) = &mut self.video_player {
                player.toggle_pause();
            }
        }
        if toggle_mute {
            if let Some(player) = &mut self.video_player {
                player.toggle_mute();
            }
        }
        if nav_delta != 0 {
            self.navigate_sibling(nav_delta);
        }
        if zoom_delta != 0.0 {
            self.zoom = (self.zoom + zoom_delta).clamp(0.25, 5.0);
        }
    }
}

impl eframe::App for QuickLookApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.102, 0.106, 0.149, 0.97]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.theme_initialized {
            Self::configure_breeze_style(ctx);
            self.theme_initialized = true;
        }

        // Process IPC messages from the Unix socket (close on Space toggle or switch to new file)
        while let Ok(cmd) = self.ipc_rx.try_recv() {
            match cmd {
                IpcCommand::Toggle => {
                    self.close_window(ctx);
                    return;
                }
                IpcCommand::Open(new_path) => {
                    let canonical = std::fs::canonicalize(&new_path).unwrap_or(new_path);
                    if canonical == self.current_path {
                        // Pressing Space again on the same file closes the preview window
                        self.close_window(ctx);
                        return;
                    } else {
                        self.switch_to_path(canonical);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
            }
        }

        self.handle_shortcuts(ctx);
        self.poll_loader();
        self.poll_summary();
        self.upload_texture();

        // Top Header Bar (Draggable QuickLook Header)
        egui::TopBottomPanel::top("header_bar")
            .exact_height(42.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    // Previous / Next file arrows
                    if ui
                        .add_enabled(self.siblings.len() > 1, egui::Button::new("‹"))
                        .on_hover_text("Previous File (Left Arrow)")
                        .clicked()
                    {
                        self.navigate_sibling(-1);
                    }
                    if ui
                        .add_enabled(self.siblings.len() > 1, egui::Button::new("›"))
                        .on_hover_text("Next File (Right Arrow)")
                        .clicked()
                    {
                        self.navigate_sibling(1);
                    }

                    ui.separator();

                    // File name (Click and drag to move window)
                    let title_label = ui.add(
                        egui::Label::new(
                            RichText::new(&self.metadata.file_name)
                                .strong()
                                .size(15.0)
                                .color(Color32::from_rgb(192, 202, 245)),
                        )
                        .sense(egui::Sense::click_and_drag()),
                    );
                    if title_label.drag_started() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }

                    // Right-aligned control buttons
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(RichText::new("×").color(Color32::from_rgb(247, 118, 142)))
                            .on_hover_text("Close (Space / Esc)")
                            .clicked()
                        {
                            self.close_window(ctx);
                        }

                        if ui
                            .button(
                                RichText::new("Open With App")
                                    .color(Color32::from_rgb(122, 162, 247)),
                            )
                            .on_hover_text("Open in default application (Enter)")
                            .clicked()
                        {
                            self.open_with_default_app(ctx);
                        }

                        if ui
                            .button(
                                RichText::new("AI")
                                    .color(Color32::from_rgb(187, 154, 247)),
                            )
                            .on_hover_text("Summarize with Gemini (S)")
                            .clicked()
                        {
                            self.trigger_summary();
                        }

                        if ui
                            .button(
                                RichText::new("Inbox")
                                    .color(Color32::from_rgb(158, 206, 106)),
                            )
                            .on_hover_text("Send to Obsidian 00-inbox.md (I)")
                            .clicked()
                        {
                            self.send_to_inbox();
                        }

                        // Zoom controls for Image or PDF
                        if matches!(
                            self.preview,
                            PreviewContent::Image { .. }
                                | PreviewContent::Animation { .. }
                                | PreviewContent::Pdf { .. }
                        ) {
                            if ui.button("+").on_hover_text("Zoom In (+)").clicked() {
                                self.zoom = (self.zoom + 0.25).clamp(0.25, 5.0);
                            }
                            ui.label(format!("{:.0}%", self.zoom * 100.0));
                            if ui.button("−").on_hover_text("Zoom Out (-)").clicked() {
                                self.zoom = (self.zoom - 0.25).clamp(0.25, 5.0);
                            }
                        }

                        // Source/Rendered toggle for Markdown
                        if matches!(self.preview, PreviewContent::Code { is_markdown: true, .. }) {
                            ui.toggle_value(&mut self.markdown_raw, "Raw Source");
                        }
                    });
                });
            });

        // Bottom Status Bar (File Size, Type, Modified Date, Shortcut Hints)
        if let Some((_, _, started)) = &self.status_toast {
            if started.elapsed() >= std::time::Duration::from_millis(3500) {
                self.status_toast = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }

        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(28.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if let Some((msg, color, _)) = &self.status_toast {
                        ui.label(RichText::new(msg).size(12.0).strong().color(*color));
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "{}  •  {}  •  {}",
                                self.metadata.kind_label,
                                self.metadata.human_size,
                                self.metadata.modified_str
                            ))
                            .size(12.0)
                            .color(Color32::from_rgb(169, 177, 214)),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "[{}/{}]  Space/Esc: Close  •  ←/→: Nav  •  I: Inbox  •  S: AI  •  Enter: Open",
                                self.sibling_index + 1,
                                self.siblings.len()
                            ))
                            .size(11.5)
                            .color(Color32::from_rgb(86, 95, 137)),
                        );
                    });
                });
            });

        // Collapsible AI Summary Panel (opened via S or AI button)
        if self.summary_open {
            egui::TopBottomPanel::bottom("ai_summary_panel")
                .resizable(true)
                .default_height(180.0)
                .min_height(90.0)
                .max_height(360.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("AI Summary (gemini-helium)")
                                .strong()
                                .size(13.0)
                                .color(Color32::from_rgb(187, 154, 247)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button(
                                    RichText::new("×").color(Color32::from_rgb(247, 118, 142)),
                                )
                                .on_hover_text("Close Summary (S)")
                                .clicked()
                            {
                                self.summary_open = false;
                            }
                            if let Some(Ok(text)) = &self.summary_text {
                                if ui.small_button("Copy").clicked() {
                                    ctx.copy_text(text.clone());
                                    self.status_toast = Some((
                                        "Summary copied".to_string(),
                                        Color32::from_rgb(122, 162, 247),
                                        std::time::Instant::now(),
                                    ));
                                }
                            }
                        });
                    });
                    ui.separator();
                    if self.summary_loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Summarizing with Gemini...")
                                    .color(Color32::from_rgb(169, 177, 214)),
                            );
                        });
                    } else if let Some(res) = &self.summary_text {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| match res {
                                Ok(text) => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(text)
                                                .size(13.0)
                                                .color(Color32::from_rgb(192, 202, 245)),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                }
                                Err(err) => {
                                    ui.label(
                                        RichText::new(err)
                                            .size(12.5)
                                            .color(Color32::from_rgb(247, 118, 142)),
                                    );
                                }
                            });
                    }
                });
        }

        // Main Preview Area
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.loading && self.texture.is_none() {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
                return;
            }
            self.render_preview_body(ui, ctx);
        });
    }
}

impl QuickLookApp {
    fn render_preview_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        match &self.preview {
            PreviewContent::Image {
                width,
                height,
                original_dimensions,
                ..
            }
            | PreviewContent::Animation {
                width,
                height,
                original_dimensions,
                ..
            } => {
                // Select active animation frame and schedule repaint for the next frame
                let tex = if self.anim.len() > 1 {
                    let total: u64 = self.anim.iter().map(|(_, d)| *d as u64).sum();
                    let mut t = self.anim_start.elapsed().as_millis() as u64 % total.max(1);
                    let mut chosen = &self.anim[0];
                    for frame in &self.anim {
                        if t < frame.1 as u64 {
                            chosen = frame;
                            break;
                        }
                        t -= frame.1 as u64;
                    }
                    let remaining = (chosen.1 as u64).saturating_sub(t).max(10);
                    ctx.request_repaint_after(std::time::Duration::from_millis(remaining));
                    &chosen.0
                } else {
                    let Some(tex) = &self.texture else {
                        return;
                    };
                    tex
                };

                let avail = ui.available_size();
                let img_w = *width as f32;
                let img_h = *height as f32;
                let base_scale = ((avail.x - 24.0) / img_w)
                    .min((avail.y - 36.0) / img_h)
                    .min(1.0);
                let final_size = Vec2::new(
                    img_w * base_scale * self.zoom,
                    img_h * base_scale * self.zoom,
                );

                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Resolution: {} × {} px",
                            original_dimensions.0, original_dimensions.1
                        ))
                        .size(12.0)
                        .color(Color32::GRAY),
                    );
                    egui::ScrollArea::both().show(ui, |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.add(egui::Image::from_texture(
                                egui::load::SizedTexture::new(tex.id(), final_size),
                            ));
                        });
                    });
                });
            }

            PreviewContent::Code {
                highlighted_sections,
                raw_text,
                syntax_name,
                truncated,
                is_markdown,
            } => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Language / Format: {syntax_name}"))
                            .size(12.0)
                            .color(Color32::from_rgb(122, 162, 247)),
                    );
                    if *truncated {
                        ui.label(
                            RichText::new(
                                "Note: Showing first 128 KB to keep memory usage low",
                            )
                            .size(12.0)
                            .color(Color32::from_rgb(224, 175, 104)),
                        );
                    }
                });
                ui.separator();

                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if *is_markdown && !self.markdown_raw {
                            markdown::render_simple_markdown(ui, raw_text);
                        } else {
                            let galley = self
                                .code_galley
                                .get_or_insert_with(|| {
                                    let mut job = egui::text::LayoutJob::default();
                                    for (style_color, bg_color, text_piece) in
                                        highlighted_sections
                                    {
                                        job.append(
                                            text_piece,
                                            0.0,
                                            egui::TextFormat {
                                                font_id: egui::FontId::monospace(13.5),
                                                color: *style_color,
                                                background: *bg_color,
                                                ..Default::default()
                                            },
                                        );
                                    }
                                    ui.fonts(|f| f.layout_job(job))
                                })
                                .clone();
                            ui.add(egui::Label::new(galley).selectable(true));
                        }
                    });
            }

            PreviewContent::Pdf {
                current_page,
                total_pages,
                info_lines,
                ..
            } => {
                let cur_page = *current_page;
                let tot_pages = *total_pages;
                let info_clone = info_lines.clone();
                let has_img = self.texture.is_some();

                let mut requested_page: Option<usize> = None;
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(cur_page > 1, egui::Button::new("‹ Previous Page"))
                        .clicked()
                    {
                        requested_page = Some(cur_page - 1);
                    }
                    ui.label(
                        RichText::new(format!(
                            "Page {} / {}",
                            cur_page,
                            tot_pages.max(cur_page)
                        ))
                        .strong(),
                    );
                    if ui
                        .add_enabled(
                            tot_pages == 0 || cur_page < tot_pages,
                            egui::Button::new("Next Page ›"),
                        )
                        .clicked()
                    {
                        requested_page = Some(cur_page + 1);
                    }
                });
                ui.separator();

                if has_img {
                    if let Some(tex) = &self.texture {
                        let tex_size = tex.size_vec2();
                        let avail = ui.available_size();
                        let scale = ((avail.x - 24.0) / tex_size.x)
                            .min((avail.y - 24.0) / tex_size.y)
                            .min(1.0)
                            * self.zoom;
                        let draw_size = tex_size * scale;

                        egui::ScrollArea::both().show(ui, |ui| {
                            ui.centered_and_justified(|ui| {
                                ui.add(egui::Image::from_texture(
                                    egui::load::SizedTexture::new(tex.id(), draw_size),
                                ));
                            });
                        });
                    }
                } else {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for line in &info_clone {
                            ui.label(RichText::new(line).monospace().size(13.0));
                        }
                    });
                }

                if let Some(p) = requested_page {
                    self.change_pdf_page(p);
                }
            }

            PreviewContent::Media {
                kind_title,
                is_video,
                metadata_pairs,
                ..
            } => {
                let is_vid = *is_video;
                let title_clone = kind_title.clone();
                let meta_clone = metadata_pairs.clone();

                ui.vertical_centered(|ui| {
                    if !is_vid {
                        ui.add_space(6.0);
                        ui.heading(
                            RichText::new(&title_clone).color(Color32::from_rgb(122, 162, 247)),
                        );
                        ui.add_space(6.0);
                    }

                    if let Some(tex) = &self.texture {
                        let size = tex.size_vec2();
                        let cap_w = if is_vid { 780.0 } else { 520.0 };
                        let max_w = (ui.available_width() - 24.0).min(cap_w);
                        let max_h = (ui.available_height() * if is_vid { 0.68 } else { 0.50 })
                            .min(if is_vid { 440.0 } else { 320.0 });
                        let scale = (max_w / size.x).min(max_h / size.y).min(1.0);
                        let img_resp = ui.add(
                            egui::Image::from_texture(egui::load::SizedTexture::new(
                                tex.id(),
                                size * scale,
                            ))
                            .rounding(6.0)
                            .sense(egui::Sense::click()),
                        );
                        if is_vid && img_resp.clicked() {
                            if let Some(player) = &mut self.video_player {
                                player.toggle_pause();
                            }
                        }
                        ui.add_space(8.0);
                    }

                    // Interactive Video Player Controls Bar
                    if let Some(player) = &mut self.video_player {
                        egui::Frame::none()
                            .fill(Color32::from_rgb(22, 22, 30))
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(47, 53, 73)))
                            .rounding(6.0)
                            .inner_margin(egui::Margin::symmetric(12.0, 6.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let play_label =
                                        if player.paused { "▶ Play" } else { "⏸ Pause" };
                                    if ui
                                        .button(RichText::new(play_label).strong().size(13.0))
                                        .clicked()
                                    {
                                        player.toggle_pause();
                                    }

                                    if ui.button("⏪ -5s").clicked() {
                                        player.seek(player.position - 5.0);
                                    }
                                    if ui.button("+5s ⏩").clicked() {
                                        player.seek(player.position + 5.0);
                                    }

                                    let mute_label =
                                        if player.muted { "🔇 Muted" } else { "🔊 Audio" };
                                    if ui.button(mute_label).clicked() {
                                        player.toggle_mute();
                                    }

                                    if player.duration > 0.0 {
                                        let mut pos = player.position;
                                        let dur = player.duration;
                                        ui.spacing_mut().slider_width =
                                            (ui.available_width() - 115.0).max(80.0);
                                        let slider_resp = ui.add(
                                            egui::Slider::new(&mut pos, 0.0..=dur)
                                                .show_value(false),
                                        );
                                        if slider_resp.changed() {
                                            player.seek(pos);
                                        }
                                        ui.label(
                                            RichText::new(format!(
                                                "{} / {}",
                                                format_duration(player.position),
                                                format_duration(dur)
                                            ))
                                            .monospace()
                                            .size(12.0)
                                            .color(Color32::from_rgb(169, 177, 214)),
                                        );
                                    }
                                });
                            });
                        ui.add_space(8.0);
                    } else if ui
                        .button(RichText::new("Play in Media Player").size(14.0).strong())
                        .clicked()
                    {
                        let _ = Command::new("xdg-open").arg(&self.current_path).spawn();
                    }

                    egui::Grid::new("media_meta_grid")
                        .striped(true)
                        .spacing([20.0, 4.0])
                        .show(ui, |ui| {
                            for (k, v) in &meta_clone {
                                ui.label(
                                    RichText::new(k)
                                        .strong()
                                        .size(12.5)
                                        .color(Color32::from_rgb(169, 177, 214)),
                                );
                                ui.label(RichText::new(v).monospace().size(12.5));
                                ui.end_row();
                            }
                        });
                });
            }

            PreviewContent::DirectoryOrArchive {
                summary,
                entries,
            } => {
                ui.label(
                    RichText::new(summary)
                        .strong()
                        .size(14.0)
                        .color(Color32::from_rgb(122, 162, 247)),
                );
                ui.separator();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("archive_entries_grid")
                            .striped(true)
                            .num_columns(2)
                            .spacing([24.0, 4.0])
                            .show(ui, |ui| {
                                for (name, size_str) in entries {
                                    ui.label(RichText::new(name).monospace().size(13.0));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(size_str)
                                                    .monospace()
                                                    .size(12.0)
                                                    .color(Color32::GRAY),
                                            );
                                        },
                                    );
                                    ui.end_row();
                                }
                            });
                    });
            }

            PreviewContent::Table {
                summary,
                headers,
                rows,
                truncated,
            } => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(summary)
                            .strong()
                            .size(14.0)
                            .color(Color32::from_rgb(122, 162, 247)),
                    );
                    if *truncated {
                        ui.label(
                            RichText::new("• Preview truncated")
                                .size(12.0)
                                .color(Color32::from_rgb(224, 175, 104)),
                        );
                    }
                });
                ui.separator();

                if headers.is_empty() {
                    ui.label(RichText::new("No rows to display.").color(Color32::GRAY));
                } else {
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            egui::Grid::new("delimited_table_grid")
                                .striped(true)
                                .num_columns(headers.len() + 1)
                                .spacing([16.0, 5.0])
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("#")
                                            .monospace()
                                            .strong()
                                            .size(12.0)
                                            .color(Color32::from_rgb(86, 95, 137)),
                                    );
                                    for h in headers {
                                        ui.label(
                                            RichText::new(h)
                                                .monospace()
                                                .strong()
                                                .size(12.5)
                                                .color(Color32::from_rgb(122, 162, 247)),
                                        );
                                    }
                                    ui.end_row();

                                    for (idx, row) in rows.iter().enumerate() {
                                        ui.label(
                                            RichText::new(format!("{}", idx + 1))
                                                .monospace()
                                                .size(11.5)
                                                .color(Color32::from_rgb(86, 95, 137)),
                                        );
                                        for cell in row {
                                            ui.label(
                                                RichText::new(cell)
                                                    .monospace()
                                                    .size(12.5)
                                                    .color(Color32::from_rgb(192, 202, 245)),
                                            );
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                }
            }

            PreviewContent::Unsupported { reason, hex_preview } => {
                ui.vertical_centered(|ui| {
                    ui.add_space(16.0);
                    ui.label(RichText::new(&self.metadata.icon).size(48.0));
                    ui.heading(&self.metadata.file_name);
                    ui.label(RichText::new(reason).color(Color32::GRAY));
                    ui.add_space(12.0);
                });

                if !hex_preview.is_empty() {
                    ui.separator();
                    ui.label(
                        RichText::new("Binary (Hex) Header Preview (First 512 Bytes):")
                            .size(12.0)
                            .color(Color32::GRAY),
                    );
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(hex_preview)
                                    .monospace()
                                    .size(12.5)
                                    .color(Color32::from_rgb(192, 202, 245)),
                            )
                            .selectable(true),
                        );
                    });
                }
            }
        }
    }
}
