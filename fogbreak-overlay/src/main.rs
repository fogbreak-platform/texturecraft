#![forbid(unsafe_code)]

#[cfg(target_arch = "wasm32")]
mod host_bridge;
#[cfg(target_arch = "wasm32")]
mod theme;

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("fogbreak-texture only runs on wasm32-unknown-unknown");
}

#[cfg(target_arch = "wasm32")]
fn main() {
    web_app::start();
}

#[cfg(target_arch = "wasm32")]
mod web_app {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::Write as _;
    use std::rc::Rc;
    use std::sync::mpsc::{Receiver, Sender};

    use base64::Engine as _;
    use eframe::egui;
    use js_sys::Function;
    use serde_json::{Value, json};
    use texturecraft_engine::Session;
    use texturecraft_engine::core::PROJECT_EXT;
    use texturecraft_ui_egui::{ControlRequest, TextureCraftApp};
    use texturecraft_ui_egui::theme::{Accent, Brightness};
    use texturecraft_ui_egui::web_files::{IMAGE_EXTS, MATERIAL_EXTS};
    use wasm_bindgen::JsCast as _;
    use wasm_bindgen::closure::Closure;

    use crate::host_bridge::{
        ActionKind, ActionQueue, HostContext, build_ready_detail, dispatch_host_event,
        encode_b64, export_slug, install_host_rpc, mime_for_format, reject_err, resolve_ok,
    };
    use crate::theme::{self, ThemeMode};

    const CANVAS_ID: &str = "fogbreak_canvas";
    const DEPTH_BITS: u8 = 24;
    const IMPORT_MESH_RESOLUTION: u32 = 1024;

    struct PendingControlReply {
        rx: Receiver<Value>,
        resolve: Function,
        reject: Function,
    }

    struct FogbreakTextureOverlay {
        app: TextureCraftApp,
        queue: ActionQueue,
        control_tx: Sender<ControlRequest>,
        pending_replies: Vec<PendingControlReply>,
        host_ctx: HostContext,
        applied_style: Option<(ThemeMode, Brightness, Accent)>,
        ready_emitted: bool,
        last_dirty: bool,
    }

    impl FogbreakTextureOverlay {
        fn new(cc: &eframe::CreationContext<'_>, session: Session) -> Self {
            texturecraft_ui_egui::framework::install_headless(&cc.egui_ctx);
            let mode = theme::initial_theme_mode();
            theme::sync_dom_theme(mode);

            let mut app = TextureCraftApp::new(cc, session);
            if let Some(rs) = &cc.wgpu_render_state {
                let backend = rs.adapter.get_info().backend;
                log::info!("Fogbreak Texture: wgpu backend {backend:?}");
                if backend == eframe::wgpu::Backend::Gl {
                    app.banner = Some(texturecraft_ui_egui::WEBGL_NOTICE);
                }
            }
            app.ui.prefs.brightness = mode.to_brightness();

            let (control_tx, control_rx) = std::sync::mpsc::channel();
            app.control = Some(control_rx);

            let queue: ActionQueue = Rc::new(RefCell::new(VecDeque::new()));
            install_host_rpc(Rc::clone(&queue), cc.egui_ctx.clone());

            let host_ctx = HostContext {
                app_title: "Fogbreak Texture".to_owned(),
                theme: mode,
                dirty: app.session.modified,
            };

            Self {
                app,
                queue,
                control_tx,
                pending_replies: Vec::new(),
                host_ctx,
                applied_style: None,
                ready_emitted: false,
                last_dirty: false,
            }
        }

        fn send_control(&mut self, method: &str, params: Value, resolve: Function, reject: Function, ctx: &egui::Context) {
            let (req, rx) = ControlRequest::new(method.to_owned(), params);
            if self.control_tx.send(req).is_err() {
                reject_err(&reject, "control channel closed");
                return;
            }
            self.pending_replies.push(PendingControlReply { rx, resolve, reject });
            ctx.request_repaint();
        }

        fn drain_actions(&mut self, ctx: &egui::Context) {
            let actions: Vec<_> = self.queue.borrow_mut().drain(..).collect();
            for action in actions {
                match action.kind {
                    ActionKind::ExecuteCommand { cmd, params } => {
                        self.send_control(
                            "command.run",
                            json!({ "id": cmd, "params": params }),
                            action.resolve,
                            action.reject,
                            ctx,
                        );
                    }
                    ActionKind::ExecuteRaw { method, params } => match method.as_str() {
                        "doc.inspect" => {
                            self.send_control("session.inspect", json!({}), action.resolve, action.reject, ctx);
                        }
                        "theme.set" => {
                            let mode_str = params.get("theme").or_else(|| params.get("mode")).and_then(Value::as_str).unwrap_or("dark");
                            match ThemeMode::from_str_opt(mode_str) {
                                Some(mode) => {
                                    self.apply_theme_mode(ctx, mode);
                                    resolve_ok(&action.resolve, &json!({ "theme": mode.as_str() }));
                                }
                                None => reject_err(&action.reject, "theme must be 'light' or 'dark'"),
                            }
                        }
                        "io.import" => {
                            if let Some(b64) = params.get("base64").or_else(|| params.get("data")).and_then(Value::as_str) {
                                let clean = b64.split(',').next_back().unwrap_or(b64).trim();
                                match base64::engine::general_purpose::STANDARD.decode(clean) {
                                    Ok(bytes) => {
                                        let name = params.get("name").and_then(Value::as_str).map(str::to_owned);
                                        self.handle_open(bytes, name, &action.resolve, &action.reject);
                                    }
                                    Err(e) => reject_err(&action.reject, &format!("invalid base64: {e}")),
                                }
                            } else {
                                reject_err(&action.reject, "missing `data` or `base64`");
                            }
                        }
                        "io.export" => {
                            let format = params
                                .get("format")
                                .and_then(Value::as_str)
                                .unwrap_or("tcraft")
                                .trim_start_matches('.')
                                .to_ascii_lowercase();
                            self.handle_export(&format, &params, &action.resolve, &action.reject);
                        }
                        "screenshot" => {
                            let view = params.get("view").and_then(Value::as_str);
                            match view {
                                Some(v @ ("2d" | "3d")) => {
                                    self.send_control("viewport.screenshot", json!({ "view": v }), action.resolve, action.reject, ctx);
                                }
                                _ => {
                                    self.send_control("ui.screenshot", json!({}), action.resolve, action.reject, ctx);
                                }
                            }
                        }
                        _ => {
                            self.send_control(&method, params, action.resolve, action.reject, ctx);
                        }
                    },
                    ActionKind::OpenDocument { bytes, name } => {
                        self.handle_open(bytes, name, &action.resolve, &action.reject);
                    }
                    ActionKind::ExportDocument { format, params } => {
                        self.handle_export(&format, &params, &action.resolve, &action.reject);
                    }
                    ActionKind::Screenshot { view } => match view.as_deref() {
                        Some(v @ ("2d" | "3d")) => {
                            self.send_control("viewport.screenshot", json!({ "view": v }), action.resolve, action.reject, ctx);
                        }
                        _ => {
                            self.send_control("ui.screenshot", json!({}), action.resolve, action.reject, ctx);
                        }
                    },
                    ActionKind::SetTheme { mode } => {
                        self.apply_theme_mode(ctx, mode);
                        resolve_ok(&action.resolve, &json!({ "theme": mode.as_str() }));
                    }
                    ActionKind::InspectDoc => {
                        self.send_control("session.inspect", json!({}), action.resolve, action.reject, ctx);
                    }
                    ActionKind::InspectUi => {
                        self.send_control("ui.inspect", json!({}), action.resolve, action.reject, ctx);
                    }
                }
            }
        }

        fn apply_theme_mode(&mut self, ctx: &egui::Context, mode: ThemeMode) {
            self.host_ctx.theme = mode;
            self.app.ui.prefs.brightness = mode.to_brightness();
            self.applied_style = None;
            theme::sync_dom_theme(mode);
            theme::apply_theme(ctx, mode);
            dispatch_host_event("theme", &json!({ "theme": mode.as_str() }));
            ctx.request_repaint();
        }

        fn handle_open(&mut self, bytes: Vec<u8>, name: Option<String>, resolve: &Function, reject: &Function) {
            let filename = name.unwrap_or_else(|| format!("project.{PROJECT_EXT}"));
            let path = std::path::Path::new(&filename);
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();

            if IMAGE_EXTS.contains(&ext.as_str()) {
                if !self.app.session.project_open {
                    reject_err(reject, "no project is open");
                    return;
                }
                match self.app.session.import_resource_bytes(&filename, bytes) {
                    Ok(res_name) => {
                        let out = json!({ "ok": true, "kind": "resource", "name": res_name });
                        dispatch_host_event("open", &out);
                        resolve_ok(resolve, &out);
                    }
                    Err(e) => reject_err(reject, &e.to_string()),
                }
                return;
            }

            if MATERIAL_EXTS.contains(&ext.as_str()) {
                if !self.app.session.project_open {
                    reject_err(reject, "no project is open");
                    return;
                }
                match self.app.session.add_smart_material_bytes(&bytes) {
                    Ok(()) => {
                        let out = json!({ "ok": true, "kind": "material", "name": filename });
                        dispatch_host_event("open", &out);
                        resolve_ok(resolve, &out);
                    }
                    Err(e) => reject_err(reject, &e.to_string()),
                }
                return;
            }

            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Untitled");
            let next = if ext == PROJECT_EXT || ext.is_empty() {
                Session::from_project_bytes(&bytes)
            } else {
                Session::from_mesh_bytes(&filename, &bytes, IMPORT_MESH_RESOLUTION, stem)
            };

            match next {
                Ok(session) => {
                    self.app.session.switch_to(session);
                    self.app.pbr_import = None;
                    self.app.resize = None;
                    self.app.layer_panel = Default::default();
                    self.app.session.modified = false;
                    let out = json!({
                        "ok": true,
                        "name": self.app.session.doc.project.name,
                        "textureSets": self.app.session.doc.project.texture_sets.len(),
                    });
                    dispatch_host_event("open", &out);
                    resolve_ok(resolve, &out);
                }
                Err(e) => reject_err(reject, &e.to_string()),
            }
        }

        fn handle_export(&mut self, format: &str, params: &Value, resolve: &Function, reject: &Function) {
            if !self.app.session.project_open {
                reject_err(reject, "no project is open");
                return;
            }
            let stem = export_slug(&self.app.session.doc.project.name);
            let res: Result<(String, &'static str, Vec<u8>), String> = match format {
                "tcraft" => self
                    .app
                    .session
                    .to_project_bytes()
                    .map(|bytes| (format!("{stem}.{PROJECT_EXT}"), "application/zip", bytes))
                    .map_err(|e| e.to_string()),
                "glb" => self
                    .app
                    .session
                    .mesh_glb_bytes_with_normals(self.app.ui.mesh_recompute_normals)
                    .map(|bytes| (format!("{stem}.glb"), "model/gltf-binary", bytes))
                    .map_err(|e| e.to_string()),
                "usdz" => self
                    .app
                    .session
                    .mesh_usd_with_normals(texturecraft_engine::formats::UsdFormat::Usdz, self.app.ui.mesh_recompute_normals)
                    .map(|u| (format!("{stem}.usdz"), "model/vnd.usdz+zip", u.bytes))
                    .map_err(|e| e.to_string()),
                "obj" => self
                    .app
                    .session
                    .mesh_obj_bytes_with_normals(self.app.ui.mesh_recompute_normals)
                    .map(|bytes| (format!("{stem}.obj"), "text/plain", bytes))
                    .map_err(|e| e.to_string()),
                fmt => {
                    let mut export_params = params.clone();
                    if let Some(obj) = export_params.as_object_mut()
                        && fmt != "zip"
                        && !obj.contains_key("format")
                    {
                        obj.insert("format".to_owned(), Value::String(fmt.to_owned()));
                    }
                    texturecraft_engine::file_cmds::export_options(&self.app.session, &export_params, "file.exportTextures")
                        .and_then(|options| {
                            let sets: Vec<usize> = (0..self.app.session.doc.project.texture_sets.len()).collect();
                            let mut files = self.app.session.export_files(&sets, &options)?;
                            texturecraft_engine::formats::skip_repeated_names(&mut files);
                            Ok(files)
                        })
                        .map_err(|e| e.to_string())
                        .and_then(|files| {
                            if files.len() == 1 && fmt != "zip" {
                                let f = &files[0];
                                let ext = f.name.rsplit('.').next().unwrap_or(fmt);
                                Ok((f.name.clone(), mime_for_format(ext), f.bytes.clone()))
                            } else {
                                let mut zip = craft_zip::Writer::new();
                                for f in files {
                                    zip.add_with(&f.name, craft_zip::Compression::Deflated, |out| out.write_all(&f.bytes))
                                        .map_err(|e| e.to_string())?;
                                }
                                let archive = zip.finish().map_err(|e| e.to_string())?;
                                Ok((format!("{stem}_textures.zip"), "application/zip", archive))
                            }
                        })
                }
            };

            match res {
                Ok((filename, mime, bytes)) => {
                    let out = json!({
                        "filename": filename,
                        "mimeType": mime,
                        "byteLength": bytes.len(),
                        "data": encode_b64(&bytes),
                    });
                    dispatch_host_event("save", &json!({ "filename": filename, "byteLength": bytes.len() }));
                    resolve_ok(resolve, &out);
                }
                Err(e) => reject_err(reject, &e),
            }
        }

        fn flush_control_replies(&mut self) {
            let mut remaining = Vec::with_capacity(self.pending_replies.len());
            for pending in self.pending_replies.drain(..) {
                match pending.rx.try_recv() {
                    Ok(reply) => {
                        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
                            let result = reply.get("result").cloned().unwrap_or(Value::Null);
                            resolve_ok(&pending.resolve, &result);
                        } else {
                            let msg = reply
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("control request failed");
                            reject_err(&pending.reject, msg);
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => remaining.push(pending),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        reject_err(&pending.reject, "control reply channel disconnected");
                    }
                }
            }
            self.pending_replies = remaining;
        }
    }

    impl eframe::App for FogbreakTextureOverlay {
        fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
            eframe::App::raw_input_hook(&mut self.app, ctx, raw);
        }

        fn auto_save_interval(&self) -> std::time::Duration {
            eframe::App::auto_save_interval(&self.app)
        }

        fn save(&mut self, storage: &mut dyn eframe::Storage) {
            eframe::App::save(&mut self.app, storage);
        }

        fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            self.drain_actions(ctx);
            eframe::App::logic(&mut self.app, ctx, frame);
            self.flush_control_replies();

            let style_key = (self.host_ctx.theme, self.app.ui.prefs.brightness, self.app.ui.prefs.accent);
            if self.applied_style != Some(style_key) {
                theme::apply_theme(ctx, self.host_ctx.theme);
                self.applied_style = Some(style_key);
            }

            if self.app.session.modified != self.last_dirty {
                self.last_dirty = self.app.session.modified;
                self.host_ctx.dirty = self.last_dirty;
                dispatch_host_event("dirty", &json!({ "dirty": self.last_dirty }));
            }

            if !self.ready_emitted {
                self.ready_emitted = true;
                dispatch_host_event("ready", &build_ready_detail(&self.host_ctx));
            }
        }

        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            eframe::App::ui(&mut self.app, ui, frame);
        }
    }

    pub fn start() {
        eframe::WebLogger::init(log::LevelFilter::Info).ok();
        capture_app_shortcuts();
        wasm_bindgen_futures::spawn_local(async {
            let Some(document) = web_sys::window().and_then(|w| w.document()) else {
                log::error!("no document");
                return;
            };
            let result = match document
                .get_element_by_id(CANVAS_ID)
                .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            {
                Some(canvas) => run(canvas).await,
                None => Err(format!("missing <canvas id=\"{CANVAS_ID}\">")),
            };
            if let Err(message) = result {
                log::error!("Fogbreak Texture failed to start: {message}");
                dispatch_host_event("failed", &json!({ "message": message }));
            }
        });
    }

    async fn run(canvas: web_sys::HtmlCanvasElement) -> Result<(), String> {
        let session = Session::closed().map_err(|e| e.to_string())?;
        let mut options = eframe::WebOptions { depth_buffer: DEPTH_BITS, ..Default::default() };
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(|cc| Ok(Box::new(FogbreakTextureOverlay::new(cc, session)))),
            )
            .await
            .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))
    }

    fn capture_app_shortcuts() {
        let Some(window) = web_sys::window() else { return };
        let on_key = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(|e: web_sys::KeyboardEvent| {
            let key = eframe::egui::Key::from_name(&e.key()).or_else(|| eframe::egui::Key::from_name(&e.code()));
            let Some(key) = key else { return };
            let mods = eframe::egui::Modifiers {
                alt: e.alt_key(),
                ctrl: e.ctrl_key(),
                shift: e.shift_key(),
                mac_cmd: e.meta_key(),
                command: e.ctrl_key() || e.meta_key(),
            };
            if texturecraft_ui_egui::keymap::captured(mods, key) {
                e.prevent_default();
            }
        });
        let options = web_sys::AddEventListenerOptions::new();
        options.set_capture(true);
        if let Err(e) = window.add_event_listener_with_callback_and_add_event_listener_options("keydown", on_key.as_ref().unchecked_ref(), &options) {
            log::warn!("couldn't capture shortcuts: {e:?}");
        }
        on_key.forget();
    }

    fn query() -> String {
        web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
    }
}
