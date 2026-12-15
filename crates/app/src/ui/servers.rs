//! Saved servers and the SSL mode in the connection bar. Passwords are never
//! saved.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{Disableable as _, IndexPath, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use pgessentials_core::config::{Config, ServerProfile};
use pgessentials_core::conn::SslMode;
use pgessentials_core::log;

use super::MainView;

const SOURCE: &str = "servers";

pub(crate) struct ServersUi {
    select: Entity<SelectState<Vec<String>>>,
    name: Entity<InputState>,
    ssl: Entity<SelectState<Vec<String>>>,
}

fn ssl_labels() -> Vec<String> {
    SslMode::ALL.iter().map(|m| m.libpq().to_string()).collect()
}

fn ssl_index(mode: SslMode) -> IndexPath {
    IndexPath::new(SslMode::ALL.iter().position(|m| *m == mode).unwrap_or(1))
}

impl ServersUi {
    pub(crate) fn new(
        config: &Config,
        default_ssl: SslMode,
        window: &mut Window,
        cx: &mut Context<MainView>,
        subs: &mut Vec<Subscription>,
    ) -> Self {
        let names: Vec<String> = config.servers.iter().map(|s| s.name.clone()).collect();
        let select = cx.new(|cx| SelectState::new(names, None, window, cx));
        let name = cx.new(|cx| InputState::new(window, cx));
        let ssl_mode = config.ssl.unwrap_or(default_ssl);
        let ssl =
            cx.new(|cx| SelectState::new(ssl_labels(), Some(ssl_index(ssl_mode)), window, cx));
        subs.push(cx.subscribe_in(
            &select,
            window,
            |this: &mut MainView, _, ev: &SelectEvent<Vec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(name)) = ev {
                    this.apply_server(name.clone(), window, cx);
                }
            },
        ));
        Self { select, name, ssl }
    }
}

impl MainView {
    pub(crate) fn current_ssl(&self, cx: &App) -> SslMode {
        self.servers
            .ssl
            .read(cx)
            .selected_value()
            .and_then(|v| SslMode::from_libpq(v))
            .unwrap_or_default()
    }

    /// Fills the connection fields from a saved server.
    fn apply_server(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.config.server(&name).cloned() else {
            return;
        };
        for (input, value) in [
            (&self.host, p.host.clone()),
            (&self.port, p.port.to_string()),
            (&self.user, p.user.clone()),
            (&self.database, p.database.clone()),
        ] {
            input.update(cx, |i, cx| i.set_value(value, window, cx));
        }
        self.password
            .update(cx, |i, cx| i.set_value(String::new(), window, cx));
        self.servers
            .name
            .update(cx, |i, cx| i.set_value(name, window, cx));
        self.servers.ssl.update(cx, |s, cx| {
            s.set_selected_index(Some(ssl_index(p.ssl)), window, cx)
        });
        cx.notify();
    }

    fn refresh_server_select(
        &mut self,
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let names: Vec<String> = self.config.servers.iter().map(|s| s.name.clone()).collect();
        let index = selected
            .and_then(|n| names.iter().position(|x| x == n))
            .map(IndexPath::new);
        self.servers.select.update(cx, |s, cx| {
            s.set_items(names, window, cx);
            s.set_selected_index(index, window, cx);
        });
    }

    fn save_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.servers.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            let msg = self.s().server_name_required;
            self.set_status(msg, true, cx);
            return;
        }
        let params = match self.read_params(cx) {
            Ok(p) => p,
            Err(msg) => {
                self.set_status(msg, true, cx);
                return;
            }
        };
        self.config.upsert_server(ServerProfile {
            name: name.clone(),
            host: params.host,
            port: params.port,
            user: params.user,
            database: params.dbname,
            ssl: params.ssl,
        });
        self.save_config();
        log::info(SOURCE, "SERVER_SAVED")
            .ctx("name", name.clone())
            .write();
        self.refresh_server_select(Some(&name), window, cx);
        let text = crate::i18n::fmt(self.s().server_saved, &[&name]);
        self.set_status(text, false, cx);
    }

    fn delete_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.servers.name.read(cx).value().trim().to_string();
        if !self.config.remove_server(&name) {
            return;
        }
        self.save_config();
        log::info(SOURCE, "SERVER_REMOVED")
            .ctx("name", name.clone())
            .write();
        self.servers
            .name
            .update(cx, |i, cx| i.set_value(String::new(), window, cx));
        self.refresh_server_select(None, window, cx);
        let text = crate::i18n::fmt(self.s().server_removed, &[&name]);
        self.set_status(text, false, cx);
    }

    pub(crate) fn render_ssl_field(&self) -> AnyElement {
        v_flex()
            .gap_1()
            .child(div().text_xs().child(self.s().ssl))
            .child(
                Select::new(&self.servers.ssl)
                    .small()
                    .w(px(110.))
                    .accessibility_label(self.s().ssl),
            )
            .into_any_element()
    }

    pub(crate) fn render_servers_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let has_servers = !self.config.servers.is_empty();
        let name = self.servers.name.read(cx).value().trim().to_string();
        let saved = self.config.server(&name).is_some();
        h_flex()
            .gap_2()
            .items_center()
            .child(div().text_xs().child(s.saved_servers))
            .child(
                Select::new(&self.servers.select)
                    .accessibility_label(s.saved_servers)
                    .small()
                    .w(px(200.))
                    .placeholder("—")
                    .disabled(!has_servers),
            )
            .child(div().text_xs().child(s.server_name))
            .child(Input::new(&self.servers.name).small().w(px(160.)))
            .child(Button::new("server-save").xsmall().label(s.save).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.save_server(window, cx)),
            ))
            .child(
                Button::new("server-delete")
                    .xsmall()
                    .label(s.delete)
                    .disabled(!saved)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.delete_server(window, cx)
                    })),
            )
            .into_any_element()
    }
}
