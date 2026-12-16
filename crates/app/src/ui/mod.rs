//! The single main window.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use pgessentials_core::config::{self, Config};
use pgessentials_core::conn::{self, ConnParams};
use pgessentials_core::dblist::{self, DatabaseInfo};
use pgessentials_core::discovery::{self, ClientTools};
use pgessentials_core::worker::Worker;
use pgessentials_core::{Error, log};

mod backup_form;
mod console;
mod explorer;
mod forms;
mod ops;
mod server;
mod servers;
mod tables;

use crate::Profile;
use crate::i18n::{self, Lang};
use forms::Form;
use ops::{Outcome, RunningOp};

const SOURCE: &str = "ui";

pub fn run(profile: Profile, smoke: bool) {
    if smoke {
        // Prints GPUI's own diagnostics (e.g. the GPU adapter it picked).
        let _ = ::log::set_logger(&StderrLogger);
        ::log::set_max_level(::log::LevelFilter::Info);
    }
    let profile = Arc::new(profile);
    if let Some(dir) = dirs::data_local_dir() {
        let _ = log::init(&dir.join(&profile.app_id).join("logs"), &profile.app_id);
    }
    log::info(SOURCE, "APP_START")
        .ctx("version", env!("CARGO_PKG_VERSION"))
        .ctx("os", std::env::consts::OS)
        .write();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            console::bind_keys(cx);
            let icon = profile
                .icon_png
                .as_ref()
                .and_then(|png| image::load_from_memory(png).ok())
                .map(|img| Arc::new(img.to_rgba8()));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1180.), px(760.)), cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some(profile.app_name.clone().into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(760.), px(480.))),
                app_id: Some(profile.app_id.clone()),
                icon,
                ..Default::default()
            };
            let profile = profile.clone();
            let open = gpui_kit::open_window(options, cx, move |window, cx| {
                if smoke {
                    window.on_next_frame(|_, cx| {
                        println!("smoke: first frame rendered");
                        cx.quit();
                    });
                }
                cx.new(|cx| MainView::new(profile, window, cx))
            });
            cx.spawn(async move |_| {
                if let Err(e) = open.await {
                    eprintln!("cannot open the window: {e:#}");
                    log::error(SOURCE, "WINDOW_OPEN_FAILED")
                        .msg(format!("{e:#}"))
                        .write();
                    std::process::exit(1);
                }
            })
            .detach();
        });
}

/// Minimal logger for `--smoke-test` runs only.
struct StderrLogger;

impl ::log::Log for StderrLogger {
    fn enabled(&self, m: &::log::Metadata<'_>) -> bool {
        m.level() <= ::log::Level::Info
    }

    fn log(&self, r: &::log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!("{} {}: {}", r.level(), r.target(), r.args());
        }
    }

    fn flush(&self) {}
}

/// A successful connection.
pub(crate) struct Connected {
    pub params: ConnParams,
    pub server_major: u32,
    pub server_version: String,
}

pub(crate) struct Status {
    pub text: String,
    pub error: bool,
}

pub struct MainView {
    pub(crate) profile: Arc<Profile>,
    pub(crate) lang: Lang,
    pub(crate) config: Config,
    config_path: Option<PathBuf>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    database: Entity<InputState>,
    pub(crate) tools: Vec<ClientTools>,
    tools_select: Entity<SelectState<Vec<String>>>,
    tool_index: usize,
    pub(crate) conn: Option<Connected>,
    connecting: bool,
    pub(crate) databases: Vec<DatabaseInfo>,
    pub(crate) selected: Option<String>,
    pub(crate) tab: usize,
    pub(crate) status: Option<Status>,
    worker: Worker,
    pub(crate) op: Option<RunningOp>,
    pub(crate) outcome: Option<Outcome>,
    pub(crate) form: Option<Form>,
    pub(crate) tables: tables::TablesState,
    pub(crate) console: console::ConsoleState,
    pub(crate) explorer: explorer::ExplorerState,
    pub(crate) server: server::ServerState,
    servers: servers::ServersUi,
    pub(crate) backup_dir_override: Option<PathBuf>,
    _subs: Vec<Subscription>,
}

impl MainView {
    fn new(profile: Arc<Profile>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config_path = config::path(&profile.app_id);
        let config = config_path
            .as_deref()
            .map(Config::load_from)
            .unwrap_or_default();
        let lang = Lang::detect(config.language.as_deref());
        crate::i18n::apply_component_locale(lang);

        let d = &profile.connection_defaults;
        // Auto-connect targets the profile's server, not the last session's.
        let remembered = (!profile.auto_connect).then_some(&config);
        let port = remembered
            .and_then(|c| c.port)
            .or(d.port)
            .unwrap_or_else(|| discovery::discover_ports()[0]);
        let host_v = remembered
            .and_then(|c| c.host.clone())
            .unwrap_or_else(|| d.host.clone());
        let user_v = remembered
            .and_then(|c| c.user.clone())
            .unwrap_or_else(|| d.user.clone());
        let db_v = remembered
            .and_then(|c| c.database.clone())
            .unwrap_or_else(|| d.database.clone());
        let ssl_mode = remembered.and_then(|c| c.ssl).unwrap_or(profile.ssl_mode);
        let password_v = d.password.clone().unwrap_or_default();

        let host = cx.new(|cx| InputState::new(window, cx).default_value(host_v));
        let port = cx.new(|cx| InputState::new(window, cx).default_value(port.to_string()));
        let user = cx.new(|cx| InputState::new(window, cx).default_value(user_v));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .default_value(password_v)
        });
        let database = cx.new(|cx| InputState::new(window, cx).default_value(db_v));
        let tools_select = cx.new(|cx| SelectState::new(Vec::<String>::new(), None, window, cx));

        let mut subs = Vec::new();
        for input in [&host, &port, &user, &password, &database] {
            subs.push(
                cx.subscribe_in(input, window, |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.connect(window, cx);
                    }
                }),
            );
        }
        subs.push(cx.subscribe_in(
            &tools_select,
            window,
            |this, _, ev: &SelectEvent<Vec<String>>, _, cx| {
                let SelectEvent::Confirm(Some(label)) = ev else {
                    return;
                };
                if let Some(i) = this.tool_labels().iter().position(|l| l == label) {
                    this.tool_index = i;
                    cx.notify();
                }
            },
        ));

        let servers = servers::ServersUi::new(&config, ssl_mode, window, cx, &mut subs);
        let mut this = Self {
            profile,
            lang,
            config,
            config_path,
            host,
            port,
            user,
            password,
            database,
            tools: Vec::new(),
            tools_select,
            tool_index: 0,
            conn: None,
            connecting: false,
            databases: Vec::new(),
            selected: None,
            tab: 0,
            status: None,
            worker: Worker::spawn("pgessentials-worker"),
            op: None,
            outcome: None,
            form: None,
            tables: tables::TablesState::new(lang, window, cx),
            console: console::ConsoleState::new(lang, window, cx),
            explorer: explorer::ExplorerState::new(window, cx),
            server: server::ServerState::new(),
            servers,
            backup_dir_override: None,
            _subs: subs,
        };
        this.discover_tools(window, cx);
        if this.profile.auto_connect {
            this.connect(window, cx);
        }
        this
    }

    pub(crate) fn s(&self) -> &'static i18n::S {
        self.lang.s()
    }

    pub(crate) fn set_status(
        &mut self,
        text: impl Into<String>,
        error: bool,
        cx: &mut Context<Self>,
    ) {
        self.status = Some(Status {
            text: text.into(),
            error,
        });
        cx.notify();
    }

    pub(crate) fn set_error(&mut self, e: &Error, cx: &mut Context<Self>) {
        let text = i18n::error_text(self.lang, e);
        self.set_status(text, true, cx);
    }

    pub(crate) fn save_config(&self) {
        if let Some(p) = &self.config_path {
            let _ = self.config.save_to(p);
        }
    }

    // ---- client tools -------------------------------------------------

    fn tool_labels(&self) -> Vec<String> {
        self.tools
            .iter()
            .map(|t| format!("{}  ({})", t.version, t.bin_dir.display()))
            .collect()
    }

    fn discover_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let extra: Vec<PathBuf> = self
            .config
            .tools_dir
            .iter()
            .chain(&self.profile.tool_dirs)
            .cloned()
            .collect();
        cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { discovery::discover_tools(&extra) })
                .await;
            this.update_in(cx, |this, window, cx| {
                log::info(SOURCE, "TOOLS_DISCOVERED")
                    .ctx("count", found.len())
                    .ctx("newest", found.first().map(|t| t.version.clone()))
                    .write();
                this.tools = found;
                this.tool_index = 0;
                this.refresh_tool_select(window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn refresh_tool_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let labels = self.tool_labels();
        let selected = (!labels.is_empty()).then(|| IndexPath::new(self.tool_index));
        self.tools_select.update(cx, |s, cx| {
            s.set_items(labels, window, cx);
            s.set_selected_index(selected, window, cx);
        });
        cx.notify();
    }

    fn choose_tools_folder(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            let probe_dir = dir.clone();
            let found = cx
                .background_executor()
                .spawn(async move { discovery::discover_tools(std::slice::from_ref(&probe_dir)) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let pos = found
                    .iter()
                    .position(|t| t.bin_dir == dir || t.bin_dir == dir.join("bin"));
                match pos {
                    Some(i) => {
                        this.config.tools_dir = Some(found[i].bin_dir.clone());
                        this.save_config();
                        this.tools = found;
                        this.tool_index = i;
                        this.refresh_tool_select(window, cx);
                    }
                    None => {
                        let msg = this.s().tools_folder_invalid;
                        this.set_status(msg, true, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// The selected client tools, if any.
    pub(crate) fn current_tools(&self) -> Option<&ClientTools> {
        self.tools.get(self.tool_index)
    }

    /// Why backup/restore are unavailable, or `None` when they can run.
    pub(crate) fn tools_problem(&self) -> Option<String> {
        let s = self.s();
        match (self.current_tools(), &self.conn) {
            (None, _) => Some(s.tools_none.to_string()),
            (Some(t), Some(c)) if !t.supports_server(c.server_major) => Some(i18n::fmt(
                s.tools_too_old,
                &[&t.version, &c.server_major.to_string()],
            )),
            _ => None,
        }
    }

    // ---- connection ---------------------------------------------------

    fn read_params(&self, cx: &App) -> Result<ConnParams, String> {
        let port_text = self.port.read(cx).value();
        let port: u16 = port_text
            .trim()
            .parse()
            .map_err(|_| format!("{}: {}", self.s().port, port_text))?;
        let password = self.password.read(cx).value().to_string();
        Ok(ConnParams {
            host: self.host.read(cx).value().trim().to_string(),
            port,
            user: self.user.read(cx).value().trim().to_string(),
            password: (!password.is_empty()).then_some(password),
            dbname: self.database.read(cx).value().trim().to_string(),
            application_name: self.profile.app_id.clone(),
            ssl: self.current_ssl(cx),
        })
    }

    pub(crate) fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connecting {
            return;
        }
        let params = match self.read_params(cx) {
            Ok(p) => p,
            Err(msg) => {
                self.set_status(msg, true, cx);
                return;
            }
        };
        self.connecting = true;
        self.status = Some(Status {
            text: self.s().connecting.to_string(),
            error: false,
        });
        cx.notify();
        let hidden = self.profile.hidden_databases.clone();
        let op = log::new_operation_id();
        log::info(SOURCE, "CONNECT_START")
            .op(&op)
            .ctx("host", params.host.clone())
            .ctx("port", params.port)
            .ctx("user", params.user.clone())
            .write();
        cx.spawn_in(window, async move |this, cx| {
            let p = params.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut client = p.connect()?;
                    let major = conn::server_major(&mut client)?;
                    let version: String = client
                        .query_one("SELECT current_setting('server_version')", &[])?
                        .get(0);
                    let dbs = dblist::list_databases(&mut client, &hidden)?;
                    Ok::<_, Error>((major, version, dbs))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.connecting = false;
                match result {
                    Ok((major, version, dbs)) => {
                        log::info(SOURCE, "CONNECT_OK")
                            .op(&op)
                            .ctx("serverVersion", version.clone())
                            .ctx("databases", dbs.len())
                            .write();
                        this.config.host = Some(params.host.clone());
                        this.config.port = Some(params.port);
                        this.config.user = Some(params.user.clone());
                        this.config.database = Some(params.dbname.clone());
                        this.config.ssl = Some(params.ssl);
                        this.save_config();
                        let text = i18n::fmt(
                            this.s().connected_to,
                            &[
                                &format!("{}@{}:{}", params.user, params.host, params.port),
                                &version,
                            ],
                        );
                        this.close_console(cx);
                        this.reset_server(cx);
                        this.conn = Some(Connected {
                            params,
                            server_major: major,
                            server_version: version,
                        });
                        this.set_databases(dbs);
                        this.ensure_server_polling(cx);
                        this.set_status(text, false, cx);
                    }
                    Err(e) => {
                        log::warn(SOURCE, "CONNECT_FAILED").op(&op).err(&e).write();
                        let ask_password =
                            matches!(e, Error::BadPassword | Error::PasswordRequired);
                        this.set_error(&e, cx);
                        if ask_password {
                            let msg = format!(
                                "{} {}",
                                i18n::error_text(this.lang, &e),
                                this.s().password_prompt
                            );
                            this.set_status(msg, true, cx);
                            this.password.update(cx, |p, cx| p.focus(window, cx));
                        }
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn disconnect(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.reset_tables();
        self.reset_explorer();
        self.close_console(cx);
        self.reset_server(cx);
        self.conn = None;
        self.databases.clear();
        self.selected = None;
        self.status = None;
        cx.notify();
    }

    fn set_databases(&mut self, dbs: Vec<DatabaseInfo>) {
        if let Some(sel) = &self.selected
            && !dbs.iter().any(|d| &d.name == sel)
        {
            self.selected = None;
        }
        self.databases = dbs;
    }

    /// Reloads the database list in the background.
    pub(crate) fn refresh_databases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &self.conn else { return };
        let params = c.params.clone();
        let hidden = self.profile.hidden_databases.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut client = params.connect()?;
                    dblist::list_databases(&mut client, &hidden)
                })
                .await;
            this.update(cx, |this, cx| match result {
                Ok(dbs) => {
                    log::info(SOURCE, "DB_LIST").ctx("count", dbs.len()).write();
                    this.set_databases(dbs);
                    cx.notify();
                }
                Err(e) => {
                    log::warn(SOURCE, "DB_LIST").err(&e).write();
                    this.set_error(&e, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn selected_info(&self) -> Option<&DatabaseInfo> {
        let sel = self.selected.as_ref()?;
        self.databases.iter().find(|d| &d.name == sel)
    }

    fn set_lang(&mut self, lang: Lang, cx: &mut Context<Self>) {
        self.lang = lang;
        crate::i18n::apply_component_locale(lang);
        self.config.language = Some(lang.code().to_string());
        self.save_config();
        self.status = None;
        cx.notify();
    }

    fn open_log(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = log::current_file() {
            if f.exists() {
                cx.open_with_system(&f);
            } else if let Some(d) = log::dir() {
                cx.open_with_system(&d);
            }
        }
    }

    // ---- rendering ----------------------------------------------------

    fn render_connection_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s();
        let field = |label: &'static str, input: &Entity<InputState>, w: f32| {
            v_flex()
                .gap_1()
                .child(div().text_xs().child(label))
                .child(Input::new(input).small().w(px(w)))
        };
        let connected = self.conn.is_some();
        let servers = self.render_servers_row(cx);
        let fields = h_flex()
            .flex_wrap()
            .gap_3()
            .items_end()
            .child(field(s.host, &self.host, 170.))
            .child(field(s.port, &self.port, 70.))
            .child(field(s.user, &self.user, 130.))
            .child(field(s.password, &self.password, 130.))
            .child(field(s.database, &self.database, 130.))
            .child(self.render_ssl_field())
            .child(
                Button::new("connect")
                    .primary()
                    .small()
                    .label(s.connect)
                    .loading(self.connecting)
                    .disabled(self.connecting)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.connect(window, cx)),
                    ),
            )
            .when(connected, |el| {
                el.child(
                    Button::new("disconnect")
                        .small()
                        .label(s.disconnect)
                        .on_click(cx.listener(Self::disconnect)),
                )
            });
        let tools = h_flex()
            .gap_2()
            .items_center()
            .child(servers)
            .child(div().text_xs().child(s.tools))
            .child(
                Select::new(&self.tools_select)
                    .small()
                    .w(px(220.))
                    .placeholder("—"),
            )
            .child(
                Button::new("tools-folder")
                    .small()
                    .label(s.choose_folder)
                    .on_click(cx.listener(Self::choose_tools_folder)),
            );
        v_flex()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(fields)
            .child(tools)
    }

    fn render_db_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy();
        let s = self.s();
        let theme = cx.theme();
        let mut list = v_flex()
            .id("db-list")
            .role(Role::List)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_0p5();
        if self.conn.is_some() && self.databases.is_empty() {
            list = list.child(
                div()
                    .p_2()
                    .text_color(theme.muted_foreground)
                    .child(s.no_databases),
            );
        }
        for db in &self.databases {
            let selected = self.selected.as_deref() == Some(db.name.as_str());
            let name = db.name.clone();
            let size = db
                .size_bytes
                .map(dblist::format_size)
                .unwrap_or_else(|| "—".into());
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("db:{}", db.name)))
                    .role(Role::ListItem)
                    .flex_shrink_0()
                    .aria_label(db.name.clone())
                    .aria_selected(selected)
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .hover(|st| st.bg(theme.muted))
                    .child(div().flex_1().truncate().child(db.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(size),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.selected = Some(name.clone());
                        this.outcome = None;
                        this.ensure_tables_loaded(cx);
                        this.ensure_explorer_loaded(cx);
                        cx.notify();
                    }))
                    .test_support(),
            );
        }
        v_flex()
            .w(px(260.))
            .h_full()
            .border_r_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .p_2()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(s.databases))
                    .child(
                        Button::new("refresh")
                            .small()
                            .ghost()
                            .label(s.refresh)
                            .disabled(self.conn.is_none())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.refresh_databases(window, cx)
                            })),
                    ),
            )
            .child(list)
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("new-db")
                            .small()
                            .label(s.new_database)
                            .disabled(self.conn.is_none() || busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.open_create_form(window, cx)
                            })),
                    )
                    .child(
                        Button::new("restore")
                            .small()
                            .label(s.restore)
                            .disabled(self.conn.is_none() || busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.pick_restore_file(window, cx)
                            })),
                    ),
            )
    }

    fn render_overview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let form_el = self.render_form(cx);
        let op_el = self.render_op(cx);
        let outcome_el = self.render_outcome(cx);
        let details = self.render_details(cx);
        v_flex()
            .id("overview")
            .size_full()
            .overflow_y_scroll()
            .children(form_el)
            .children(op_el)
            .children(outcome_el)
            .child(details)
            .into_any_element()
    }

    fn render_details(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let Some(db) = self.selected_info() else {
            return div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(if self.conn.is_some() {
                    s.select_database
                } else {
                    s.not_connected
                })
                .into_any_element();
        };
        let row = |k: &'static str, v: String| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .w(px(120.))
                        .text_color(theme.muted_foreground)
                        .child(k),
                )
                .child(v)
        };
        let mut col = v_flex()
            .p_4()
            .gap_2()
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(db.name.clone()),
            )
            .child(row(
                s.size,
                db.size_bytes
                    .map(dblist::format_size)
                    .unwrap_or_else(|| s.unknown.into()),
            ))
            .child(row(s.sessions, db.sessions.to_string()))
            .child(row(s.owner, db.owner.clone()))
            .child(row(s.encoding, db.encoding.clone()));
        if let Some(problem) = self.tools_problem() {
            col = col.child(
                div()
                    .mt_2()
                    .text_sm()
                    .text_color(theme.warning)
                    .child(problem),
            );
        }
        let busy = self.busy();
        let tools_ok = self.tools_problem().is_none();
        let folder = self
            .backup_dir_display()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| s.backup_folder_from_db.to_string());
        col = col.child(
            h_flex()
                .mt_4()
                .gap_2()
                .child(
                    Button::new("backup")
                        .primary()
                        .small()
                        .label(s.backup)
                        .disabled(busy || !tools_ok)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.start_backup(window, cx)
                        })),
                )
                .child(
                    Button::new("backup-options")
                        .small()
                        .label(s.backup_options)
                        .disabled(busy || !tools_ok)
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.open_backup_form(cx)),
                        ),
                )
                .child(
                    Button::new("drop")
                        .small()
                        .danger()
                        .label(s.drop)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_drop_form(window, cx)
                        })),
                ),
        );
        col = col.child(
            h_flex()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(s.backup_folder),
                )
                .child(div().truncate().child(folder))
                .child(
                    Button::new("backup-dir")
                        .xsmall()
                        .label(s.change)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.choose_backup_dir(window, cx)
                        })),
                ),
        );
        let maintenance =
            self.render_maintenance_buttons(pgessentials_core::maintenance::Target::Database, cx);
        col = col.child(div().mt_2().child(maintenance));
        col.into_any_element()
    }

    fn render_status_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s();
        let theme = cx.theme();
        let (text, color) = match &self.status {
            Some(st) => (
                st.text.clone(),
                if st.error {
                    theme.danger
                } else {
                    theme.muted_foreground
                },
            ),
            None => (
                match &self.conn {
                    Some(c) => i18n::fmt(
                        s.connected_to,
                        &[
                            &format!("{}@{}:{}", c.params.user, c.params.host, c.params.port),
                            &c.server_version,
                        ],
                    ),
                    None => s.not_connected.to_string(),
                },
                theme.muted_foreground,
            ),
        };
        let lang = self.lang;
        h_flex()
            .gap_2()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("status-text")
                    .flex_1()
                    .text_sm()
                    .text_color(color)
                    .max_h(px(64.))
                    .overflow_y_scroll()
                    .child(text),
            )
            .child(
                Button::new("lang-tr")
                    .xsmall()
                    .ghost()
                    .label("TR")
                    .selected_when(lang == Lang::Tr)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.set_lang(Lang::Tr, cx)),
                    ),
            )
            .child(
                Button::new("lang-en")
                    .xsmall()
                    .ghost()
                    .label("EN")
                    .selected_when(lang == Lang::En)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.set_lang(Lang::En, cx)),
                    ),
            )
            .child(
                Button::new("open-log")
                    .xsmall()
                    .label(s.open_log)
                    .on_click(cx.listener(Self::open_log)),
            )
    }
}

trait SelectedWhen {
    fn selected_when(self, on: bool) -> Self;
}

impl SelectedWhen for Button {
    fn selected_when(self, on: bool) -> Self {
        if on { self.outline() } else { self }
    }
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s();
        let tabs = [
            s.overview,
            s.tables_tab,
            s.sql_tab,
            s.objects_tab,
            s.server_tab,
        ];
        let content = match self.tab {
            1 => self.render_tables(cx),
            2 => self.render_console(cx),
            explorer::TAB => self.render_explorer(cx),
            server::TAB => self.render_server(cx),
            _ => self.render_overview(cx),
        };
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_connection_bar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.render_db_list(cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .child(
                                TabBar::new("tabs")
                                    .selected_index(self.tab)
                                    .children(tabs.into_iter().map(|t| Tab::new().label(t)))
                                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                        this.tab = *ix;
                                        this.ensure_tables_loaded(cx);
                                        this.ensure_explorer_loaded(cx);
                                        this.ensure_server_polling(cx);
                                        cx.notify();
                                    })),
                            )
                            .child(div().flex_1().min_h_0().child(content)),
                    ),
            )
            .child(self.render_status_bar(cx))
    }
}
