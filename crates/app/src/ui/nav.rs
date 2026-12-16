//! The left navigation tree, like pgAdmin's object explorer:
//! server → databases → schemas → kinds → objects → table children, plus
//! extensions, roles and tablespaces. Children load when a node is first
//! expanded; a filter narrows the loaded nodes, a search mode finds objects
//! anywhere in a database, and every node has a context menu.

use std::collections::{HashMap, HashSet};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gpui_kit_assets::IconName;

use pgessentials_core::backup::BackupOptions;
use pgessentials_core::browse::TableInfo;
use pgessentials_core::catalog::{
    self, ColumnDetail, DbObject, ObjectKind, SchemaObjects, SearchHit, TableDetails,
};
use pgessentials_core::dblist::DatabaseInfo;
use pgessentials_core::maintenance::{Target, Task};
use pgessentials_core::objops::{self, Action};
use pgessentials_core::script::{self, Script};
use pgessentials_core::{Error, log};

use super::MainView;
use crate::i18n::{self, S};

const SOURCE: &str = "nav";
const CONTEXT: &str = "NavTree";
const SEP: &str = "\u{1f}";

actions!(nav, [RefreshTree, SearchObjects, NewQuery]);

/// F5 refreshes the tree; Alt+Shift+S searches objects; Alt+Shift+Q opens a
/// query tool.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f5", RefreshTree, Some(CONTEXT)),
        KeyBinding::new("alt-shift-s", SearchObjects, None),
        KeyBinding::new("alt-shift-q", NewQuery, None),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildKind {
    Columns,
    Constraints,
    Indexes,
    Triggers,
    Partitions,
}

/// What a tree row stands for.
#[derive(Debug, Clone)]
pub(crate) enum Node {
    Server,
    Databases,
    Roles,
    Tablespaces,
    Database(String),
    Schemas(String),
    Extensions(String),
    Kind(String),
    /// Any catalog object; `db` is empty for roles and tablespaces.
    Object {
        db: String,
        object: DbObject,
    },
    Children {
        db: String,
        table: DbObject,
    },
    Column {
        db: String,
        table: DbObject,
        column: ColumnDetail,
    },
    Placeholder,
}

impl Node {
    /// The database the node lives in.
    pub(crate) fn database(&self) -> Option<&str> {
        match self {
            Node::Database(db) | Node::Schemas(db) | Node::Extensions(db) | Node::Kind(db) => {
                Some(db)
            }
            Node::Object { db, .. } | Node::Children { db, .. } | Node::Column { db, .. } => {
                (!db.is_empty()).then_some(db.as_str())
            }
            _ => None,
        }
    }
}

/// What a context-menu entry or an object button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavAction {
    Refresh,
    QueryTool,
    ViewData,
    CountRows,
    Script(Script),
    CreateScript,
    Maintenance(Task),
    Backup,
    BackupOptions,
    BackupTable,
    Restore,
    NewDatabase,
    DropDatabase,
    Object(Action),
    CopyName,
    CopyQualifiedName,
    CopyUrl,
    Search,
}

enum Load<T> {
    Loading,
    Ready(T),
    Failed,
}

struct DbTree {
    schemas: Vec<SchemaObjects>,
    extensions: Vec<DbObject>,
}

struct ServerObjects {
    roles: Vec<DbObject>,
    tablespaces: Vec<DbObject>,
}

pub(crate) struct Search {
    input: Entity<InputState>,
    db: Option<String>,
    hits: Vec<SearchHit>,
    loading: bool,
    searched: bool,
    _sub: Subscription,
}

pub(crate) struct NavState {
    tree: Entity<TreeState>,
    filter: Entity<InputState>,
    filter_text: String,
    dbs: HashMap<String, Load<DbTree>>,
    details: HashMap<(String, u32), Load<TableDetails>>,
    server: Option<Load<ServerObjects>>,
    expanded: HashSet<SharedString>,
    nodes: HashMap<SharedString, Node>,
    selected: Option<SharedString>,
    /// Selected once it appears (a search result whose parents still load).
    pending: Option<SharedString>,
    search: Option<Search>,
    /// A search hit to reveal once its database has loaded.
    pending_search: Option<(String, SearchHit)>,
    /// Clear the filter input on the next render (it needs the window).
    clear_filter_input: bool,
}

gpui_kit_assets::icon_assets!(
    TreeIcons,
    [
        Server,
        Database,
        Shapes,
        Table,
        Eye,
        Layers,
        SquareFunction,
        ListOrdered,
        Type,
        ListTree,
        Key,
        Zap,
        Puzzle,
        Users,
        HardDrive,
        Columns3,
        ChevronRight,
        ChevronDown
    ]
);

/// The components' default icons plus the tree's.
pub(crate) struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = TreeIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(TreeIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// The icon and its colour for a tree row, from the kind encoded in its id,
/// in the spirit of pgAdmin's object icons.
fn row_icon(id: &str) -> Option<(IconName, Hsla)> {
    let mut parts = id.split(SEP);
    let prefix = parts.next()?;
    let kind = match prefix {
        "obj" => parts.nth(1)?,
        "kind" => parts.nth(2)?,
        "ch" => parts.nth(2)?,
        other => other,
    };
    let (icon, color) = match kind {
        "srv" => (IconName::Server, 0x336791),
        "dbs" | "db" => (IconName::Database, 0xd4a017),
        "schs" | "schema" => (IconName::Shapes, 0xd9534f),
        "table" | "partitions" => (IconName::Table, 0x2f80ed),
        "view" => (IconName::Eye, 0x27ae60),
        "matview" => (IconName::Layers, 0x16a085),
        "function" => (IconName::SquareFunction, 0x8e44ad),
        "sequence" => (IconName::ListOrdered, 0xe67e22),
        "type" => (IconName::Type, 0xc2185b),
        "index" | "indexes" => (IconName::ListTree, 0x8d6e63),
        "constraint" | "constraints" => (IconName::Key, 0xc9a400),
        "trigger" | "triggers" => (IconName::Zap, 0xf39c12),
        "exts" | "extension" => (IconName::Puzzle, 0x2e7d32),
        "roles" | "role" => (IconName::Users, 0x1976d2),
        "tbsps" | "tablespace" => (IconName::HardDrive, 0xb8860b),
        "col" | "columns" => (IconName::Columns3, 0x607d8b),
        _ => return None,
    };
    Some((icon, rgb(color).into()))
}

fn nid(parts: &[&str]) -> SharedString {
    parts.join(SEP).into()
}

fn kind_key(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Table => "table",
        ObjectKind::View => "view",
        ObjectKind::MaterializedView => "matview",
        ObjectKind::Function => "function",
        ObjectKind::Sequence => "sequence",
        ObjectKind::Type => "type",
        ObjectKind::Index => "index",
        ObjectKind::Constraint => "constraint",
        ObjectKind::Trigger => "trigger",
        ObjectKind::Schema => "schema",
        ObjectKind::Extension => "extension",
        ObjectKind::Role => "role",
        ObjectKind::Tablespace => "tablespace",
    }
}

fn object_id(db: &str, o: &DbObject) -> SharedString {
    nid(&["obj", db, kind_key(o.kind), &o.oid.to_string()])
}

pub(crate) fn kind_label(s: &'static S, kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Table => s.kind_tables,
        ObjectKind::View => s.kind_views,
        ObjectKind::MaterializedView => s.kind_matviews,
        ObjectKind::Function => s.kind_functions,
        ObjectKind::Sequence => s.kind_sequences,
        ObjectKind::Type => s.kind_types,
        ObjectKind::Index => s.kind_indexes,
        ObjectKind::Constraint => s.constraints,
        ObjectKind::Trigger => s.kind_triggers,
        ObjectKind::Schema => s.kind_schemas,
        ObjectKind::Extension => s.kind_extensions,
        ObjectKind::Role => s.kind_roles,
        ObjectKind::Tablespace => s.kind_tablespaces,
    }
}

/// The singular name of a kind, for titles and search results.
pub(crate) fn kind_name(s: &'static S, kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Table => s.one_table,
        ObjectKind::View => s.one_view,
        ObjectKind::MaterializedView => s.one_matview,
        ObjectKind::Function => s.one_function,
        ObjectKind::Sequence => s.one_sequence,
        ObjectKind::Type => s.one_type,
        ObjectKind::Index => s.one_index,
        ObjectKind::Constraint => s.one_constraint,
        ObjectKind::Trigger => s.one_trigger,
        ObjectKind::Schema => s.one_schema,
        ObjectKind::Extension => s.one_extension,
        ObjectKind::Role => s.one_role,
        ObjectKind::Tablespace => s.one_tablespace,
    }
}

fn child_label(s: &'static S, what: ChildKind) -> &'static str {
    match what {
        ChildKind::Columns => s.columns,
        ChildKind::Constraints => s.constraints,
        ChildKind::Indexes => s.kind_indexes,
        ChildKind::Triggers => s.kind_triggers,
        ChildKind::Partitions => s.kind_partitions,
    }
}

fn child_key(what: ChildKind) -> &'static str {
    match what {
        ChildKind::Columns => "columns",
        ChildKind::Constraints => "constraints",
        ChildKind::Indexes => "indexes",
        ChildKind::Triggers => "triggers",
        ChildKind::Partitions => "partitions",
    }
}

/// Builds the tree items and the id → node map, applying the filter.
struct Builder<'a> {
    nav: &'a NavState,
    s: &'static S,
    filter: String,
    nodes: HashMap<SharedString, Node>,
}

impl Builder<'_> {
    /// An item, or `None` when the filter hides it and all its children.
    fn item(
        &mut self,
        id: SharedString,
        label: String,
        node: Node,
        folder: bool,
        children: Vec<TreeItem>,
    ) -> Option<TreeItem> {
        let filtering = !self.filter.is_empty();
        if filtering && children.is_empty() && !label.to_lowercase().contains(&self.filter) {
            return None;
        }
        let expanded = if filtering {
            !children.is_empty()
        } else {
            self.nav.expanded.contains(&id)
        };
        self.nodes.insert(id.clone(), node);
        Some(
            TreeItem::new(id, label)
                .folder(folder)
                .expanded(expanded)
                .children(children),
        )
    }

    fn placeholder(&mut self, parent: &SharedString, label: &str) -> Vec<TreeItem> {
        if !self.filter.is_empty() {
            return Vec::new();
        }
        let id: SharedString = format!("ph{SEP}{parent}").into();
        self.nodes.insert(id.clone(), Node::Placeholder);
        vec![TreeItem::new(id, label.to_string()).disabled(true)]
    }

    fn server(&mut self, label: String, dbs: &[DatabaseInfo]) -> TreeItem {
        let s = self.s;
        let mut db_items: Vec<TreeItem> = dbs.iter().filter_map(|d| self.database(d)).collect();
        if dbs.is_empty() {
            db_items = self.placeholder(&nid(&["dbs"]), s.no_databases);
        }
        let mut children: Vec<TreeItem> = self
            .item(
                nid(&["dbs"]),
                format!("{} ({})", s.databases, dbs.len()),
                Node::Databases,
                true,
                db_items,
            )
            .into_iter()
            .collect();
        let (roles, spaces) = match &self.nav.server {
            Some(Load::Ready(o)) => (Some(&o.roles), Some(&o.tablespaces)),
            _ => (None, None),
        };
        for (key, label, node, list) in [
            ("roles", s.kind_roles, Node::Roles, roles),
            ("tbsps", s.kind_tablespaces, Node::Tablespaces, spaces),
        ] {
            let id = nid(&[key]);
            let items = match list {
                Some(l) => l.iter().filter_map(|o| self.object("", o)).collect(),
                None => self.placeholder(&id, "…"),
            };
            let count = list.map(|l| format!(" ({})", l.len())).unwrap_or_default();
            children.extend(self.item(id, format!("{label}{count}"), node, true, items));
        }
        let id = nid(&["srv"]);
        self.nodes.insert(id.clone(), Node::Server);
        TreeItem::new(id, label)
            .folder(true)
            .expanded(true)
            .children(children)
    }

    fn database(&mut self, d: &DatabaseInfo) -> Option<TreeItem> {
        let s = self.s;
        let db = d.name.as_str();
        let id = nid(&["db", db]);
        let children = match self.nav.dbs.get(db) {
            None => Vec::new(),
            Some(Load::Loading) => self.placeholder(&id, "…"),
            Some(Load::Failed) => self.placeholder(&id, s.load_failed),
            Some(Load::Ready(t)) => {
                let schemas: Vec<TreeItem> = t
                    .schemas
                    .iter()
                    .filter_map(|sc| self.schema(db, sc))
                    .collect();
                let exts: Vec<TreeItem> = t
                    .extensions
                    .iter()
                    .filter_map(|o| self.object(db, o))
                    .collect();
                let mut out = Vec::new();
                out.extend(self.item(
                    nid(&["schs", db]),
                    format!("{} ({})", s.kind_schemas, t.schemas.len()),
                    Node::Schemas(db.to_string()),
                    true,
                    schemas,
                ));
                out.extend(self.item(
                    nid(&["exts", db]),
                    format!("{} ({})", s.kind_extensions, t.extensions.len()),
                    Node::Extensions(db.to_string()),
                    true,
                    exts,
                ));
                out
            }
        };
        self.item(
            id,
            d.name.clone(),
            Node::Database(d.name.clone()),
            true,
            children,
        )
    }

    fn schema(&mut self, db: &str, sc: &SchemaObjects) -> Option<TreeItem> {
        let mut kinds = Vec::new();
        for kind in ObjectKind::SCHEMA_KINDS {
            let objects: Vec<&DbObject> = sc.of_kind(kind).collect();
            let items: Vec<TreeItem> = objects.iter().filter_map(|o| self.object(db, o)).collect();
            kinds.extend(self.item(
                nid(&["kind", db, &sc.schema, kind_key(kind)]),
                format!("{} ({})", kind_label(self.s, kind), objects.len()),
                Node::Kind(db.to_string()),
                true,
                items,
            ));
        }
        let object = DbObject {
            oid: sc.oid,
            schema: sc.schema.clone(),
            name: sc.schema.clone(),
            kind: ObjectKind::Schema,
        };
        self.item(
            object_id(db, &object),
            sc.schema.clone(),
            Node::Object {
                db: db.to_string(),
                object,
            },
            true,
            kinds,
        )
    }

    fn object(&mut self, db: &str, o: &DbObject) -> Option<TreeItem> {
        let id = object_id(db, o);
        let folder = o.kind.has_columns();
        let children = if folder {
            match self.nav.details.get(&(db.to_string(), o.oid)) {
                None => Vec::new(),
                Some(Load::Loading) => self.placeholder(&id, "…"),
                Some(Load::Failed) => self.placeholder(&id, self.s.load_failed),
                Some(Load::Ready(d)) => self.relation_children(db, o, d),
            }
        } else {
            Vec::new()
        };
        self.item(
            id,
            o.name.clone(),
            Node::Object {
                db: db.to_string(),
                object: o.clone(),
            },
            folder,
            children,
        )
    }

    fn relation_children(&mut self, db: &str, table: &DbObject, d: &TableDetails) -> Vec<TreeItem> {
        let oid = table.oid.to_string();
        let child = |kind, oid: u32, name: &str| DbObject {
            oid,
            schema: table.schema.clone(),
            name: name.to_string(),
            kind,
        };
        let mut groups: Vec<(ChildKind, Vec<TreeItem>, usize)> = Vec::new();
        let columns: Vec<TreeItem> = d
            .columns
            .iter()
            .filter_map(|c| {
                self.item(
                    nid(&["col", db, &oid, &c.name]),
                    format!("{} ({})", c.name, c.type_name),
                    Node::Column {
                        db: db.to_string(),
                        table: table.clone(),
                        column: c.clone(),
                    },
                    false,
                    Vec::new(),
                )
            })
            .collect();
        groups.push((ChildKind::Columns, columns, d.columns.len()));
        if table.kind == ObjectKind::Table {
            let items = d
                .constraints
                .iter()
                .filter_map(|c| self.object(db, &child(ObjectKind::Constraint, c.oid, &c.name)))
                .collect();
            groups.push((ChildKind::Constraints, items, d.constraints.len()));
        }
        if table.kind != ObjectKind::View {
            let items = d
                .indexes
                .iter()
                .filter_map(|i| self.object(db, &child(ObjectKind::Index, i.oid, &i.name)))
                .collect();
            groups.push((ChildKind::Indexes, items, d.indexes.len()));
        }
        if table.kind != ObjectKind::MaterializedView {
            let items = d
                .triggers
                .iter()
                .filter_map(|t| self.object(db, &child(ObjectKind::Trigger, t.oid, &t.name)))
                .collect();
            groups.push((ChildKind::Triggers, items, d.triggers.len()));
        }
        if !d.partitions.is_empty() {
            let items = d
                .partitions
                .iter()
                .filter_map(|p| self.object(db, p))
                .collect();
            groups.push((ChildKind::Partitions, items, d.partitions.len()));
        }
        groups
            .into_iter()
            .filter_map(|(what, items, n)| {
                self.item(
                    nid(&["ch", db, &oid, child_key(what)]),
                    format!("{} ({n})", child_label(self.s, what)),
                    Node::Children {
                        db: db.to_string(),
                        table: table.clone(),
                    },
                    true,
                    items,
                )
            })
            .collect()
    }
}

impl NavState {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<MainView>,
        subs: &mut Vec<Subscription>,
        placeholder: &'static str,
    ) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        subs.push(cx.subscribe(
            &tree,
            |this: &mut MainView, _, ev: &TreeEvent, cx| match ev {
                TreeEvent::Expanded(id) => {
                    this.nav.expanded.insert(id.clone());
                    this.load_for(id.clone(), cx);
                }
                TreeEvent::Collapsed(id) => {
                    this.nav.expanded.remove(id);
                }
            },
        ));
        subs.push(
            cx.observe_in(&tree, window, |this: &mut MainView, tree, window, cx| {
                let id = tree.read(cx).selected_item().map(|i| i.id.clone());
                if id.is_some() && id != this.nav.selected {
                    this.nav.selected = id.clone();
                    if let Some(id) = id {
                        this.on_nav_select(id, window, cx);
                    }
                }
            }),
        );
        subs.push(cx.subscribe(
            &filter,
            |this: &mut MainView, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.nav.filter_text = input.read(cx).value().trim().to_string();
                    this.rebuild_nav(cx);
                }
            },
        ));
        Self {
            tree,
            filter,
            filter_text: String::new(),
            dbs: HashMap::new(),
            details: HashMap::new(),
            server: None,
            expanded: HashSet::new(),
            nodes: HashMap::new(),
            selected: None,
            pending: None,
            search: None,
            pending_search: None,
            clear_filter_input: false,
        }
    }
}

impl MainView {
    /// Forgets everything loaded (after connecting or disconnecting).
    pub(crate) fn reset_nav(&mut self) {
        let n = &mut self.nav;
        n.dbs.clear();
        n.details.clear();
        n.server = None;
        n.expanded = [nid(&["srv"]), nid(&["dbs"])].into_iter().collect();
        n.selected = None;
        n.pending = None;
        n.search = None;
        n.pending_search = None;
    }

    /// Rebuilds the tree from the loaded state, keeping the selection.
    pub(crate) fn rebuild_nav(&mut self, cx: &mut Context<Self>) {
        let label = self
            .conn
            .as_ref()
            .map(|c| format!("{}@{}:{}", c.params.user, c.params.host, c.params.port));
        let mut b = Builder {
            nav: &self.nav,
            s: self.s(),
            filter: self.nav.filter_text.to_lowercase(),
            nodes: HashMap::new(),
        };
        let items = match label {
            Some(l) => vec![b.server(l, &self.databases)],
            None => Vec::new(),
        };
        self.nav.nodes = b.nodes;
        // Forget children of databases that are gone.
        let names: HashSet<&str> = self.databases.iter().map(|d| d.name.as_str()).collect();
        self.nav.dbs.retain(|k, _| names.contains(k.as_str()));
        self.nav
            .details
            .retain(|(db, _), _| names.contains(db.as_str()));

        let pending = self
            .nav
            .pending
            .clone()
            .filter(|p| self.nav.nodes.contains_key(p));
        if pending.is_some() {
            self.nav.pending = None;
        }
        let keep = pending.clone().or_else(|| self.nav.selected.clone());
        self.nav.tree.update(cx, |t, cx| {
            t.set_items(items, cx);
            if let Some(id) = &keep
                && let Some(ix) = t.index_of(id)
            {
                t.set_selected_index(Some(ix), cx);
                if pending.is_some() {
                    t.scroll_to_item(ix, ScrollStrategy::Center);
                }
            }
        });
        cx.notify();
    }

    /// Loads what a node needs when it is expanded.
    fn load_for(&mut self, id: SharedString, cx: &mut Context<Self>) {
        match self.nav.nodes.get(&id).cloned() {
            Some(Node::Database(db)) if !self.nav.dbs.contains_key(&db) => self.load_db(db, cx),
            Some(Node::Object { db, object })
                if object.kind.has_columns()
                    && !self.nav.details.contains_key(&(db.clone(), object.oid)) =>
            {
                self.load_details(db, object.oid, cx)
            }
            Some(Node::Roles | Node::Tablespaces) if self.nav.server.is_none() => {
                self.load_server(cx)
            }
            _ => {}
        }
    }

    pub(crate) fn load_server(&mut self, cx: &mut Context<Self>) {
        let Some(c) = &self.conn else { return };
        let params = c.params.clone();
        self.nav.server = Some(Load::Loading);
        self.rebuild_nav(cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &params.dbname)?;
                    Ok::<_, Error>(ServerObjects {
                        roles: catalog::roles(&mut c)?,
                        tablespaces: catalog::tablespaces(&mut c)?,
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                this.nav.server = Some(match result {
                    Ok(o) => Load::Ready(o),
                    Err(e) => {
                        log::warn(SOURCE, "SERVER_OBJECTS_FAILED").err(&e).write();
                        this.set_error(&e, cx);
                        Load::Failed
                    }
                });
                this.rebuild_nav(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Loads (or reloads) the schemas and extensions of `db`.
    pub(crate) fn load_db(&mut self, db: String, cx: &mut Context<Self>) {
        let Some(c) = &self.conn else { return };
        let params = c.params.clone();
        self.nav.dbs.insert(db.clone(), Load::Loading);
        self.nav.details.retain(|(d, _), _| d != &db);
        self.rebuild_nav(cx);
        cx.spawn(async move |this, cx| {
            let d = db.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &d)?;
                    Ok::<_, Error>(DbTree {
                        schemas: catalog::objects(&mut c)?,
                        extensions: catalog::extensions(&mut c)?,
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                let loaded = match result {
                    Ok(t) => {
                        log::info(SOURCE, "OBJECTS_LOAD")
                            .ctx("database", db.clone())
                            .ctx("schemas", t.schemas.len())
                            .ctx(
                                "objects",
                                t.schemas.iter().map(|s| s.objects.len()).sum::<usize>(),
                            )
                            .write();
                        // A lone schema (usually `public`) opens by itself.
                        if let [only] = t.schemas.as_slice() {
                            this.nav.expanded.insert(nid(&["schs", &db]));
                            this.nav.expanded.insert(object_id(
                                &db,
                                &DbObject {
                                    oid: only.oid,
                                    schema: only.schema.clone(),
                                    name: only.schema.clone(),
                                    kind: ObjectKind::Schema,
                                },
                            ));
                        }
                        Load::Ready(t)
                    }
                    Err(e) => {
                        log::warn(SOURCE, "OBJECTS_FAILED").err(&e).write();
                        this.set_error(&e, cx);
                        Load::Failed
                    }
                };
                this.nav.dbs.insert(db.clone(), loaded);
                match this.nav.pending_search.take() {
                    Some((pdb, hit)) if pdb == db => this.reveal(pdb, hit, false, cx),
                    other => {
                        this.nav.pending_search = other;
                        this.rebuild_nav(cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Loads (or reloads) the columns, constraints, indexes and triggers of
    /// a relation.
    pub(crate) fn load_details(&mut self, db: String, oid: u32, cx: &mut Context<Self>) {
        let Some(c) = &self.conn else { return };
        let params = c.params.clone();
        let key = (db.clone(), oid);
        self.nav.details.insert(key.clone(), Load::Loading);
        self.rebuild_nav(cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &db)?;
                    catalog::table_details(&mut c, oid)
                })
                .await;
            this.update(cx, |this, cx| {
                let loaded = match result {
                    Ok(d) => Load::Ready(d),
                    Err(e) => {
                        log::warn(SOURCE, "TABLE_DETAILS_FAILED").err(&e).write();
                        this.set_error(&e, cx);
                        Load::Failed
                    }
                };
                this.nav.details.insert(key, loaded);
                this.rebuild_nav(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Reloads what is under `node`.
    fn refresh_node(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) {
        match node {
            Node::Server | Node::Databases => {
                self.refresh_databases(window, cx);
                self.load_server(cx);
            }
            Node::Roles | Node::Tablespaces => self.load_server(cx),
            Node::Object { db, object } if object.kind.has_columns() => {
                self.load_details(db.clone(), object.oid, cx);
                self.refresh_subject(window, cx);
            }
            Node::Children { db, table, .. } | Node::Column { db, table, .. } => {
                self.load_details(db.clone(), table.oid, cx)
            }
            Node::Object { db, .. } if db.is_empty() => self.load_server(cx),
            other => {
                if let Some(db) = other.database() {
                    self.load_db(db.to_string(), cx);
                }
                self.refresh_subject(window, cx);
            }
        }
    }

    /// The labels from the root to the selected row.
    fn selected_path(&self, cx: &App) -> Vec<SharedString> {
        let t = self.nav.tree.read(cx);
        let Some(mut ix) = t.selected_index() else {
            return Vec::new();
        };
        let mut path = Vec::new();
        let Some(mut depth) = t.entry(ix).map(|e| e.depth()) else {
            return path;
        };
        path.push(
            t.entry(ix)
                .map(|e| e.item().label.clone())
                .unwrap_or_default(),
        );
        while depth > 0 && ix > 0 {
            ix -= 1;
            if let Some(e) = t.entry(ix)
                && e.depth() < depth
            {
                depth = e.depth();
                path.push(e.item().label.clone());
            }
        }
        path.reverse();
        path
    }

    /// Makes `db` the database the Overview and Tables tabs work on.
    pub(crate) fn select_database(&mut self, db: &str, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(db) {
            self.selected = Some(db.to_string());
            self.outcome = None;
            self.ensure_tables_loaded(cx);
        }
    }

    fn on_nav_select(&mut self, id: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.nav.nodes.get(&id).cloned() else {
            return;
        };
        if let Some(db) = node.database() {
            self.select_database(db, cx);
        }
        let path = self.selected_path(cx);
        match node {
            Node::Server => {
                self.tab = super::server::TAB;
                self.ensure_server_polling(cx);
            }
            Node::Database(_) => {
                if self.tab == super::explorer::TAB || self.tab == super::server::TAB {
                    self.tab = 0;
                }
            }
            Node::Object { db, object } => self.show_object(db, object, path, window, cx),
            Node::Column { db, table, column } => self.show_column(db, table, column, path, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Opens search mode for the selected database.
    pub(crate) fn open_search(
        &mut self,
        db: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let db = db.or_else(|| self.selected.clone());
        let placeholder = self.s().search_placeholder;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.run_search(cx);
            }
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        self.nav.search = Some(Search {
            input,
            db,
            hits: Vec::new(),
            loading: false,
            searched: false,
            _sub: sub,
        });
        cx.notify();
    }

    fn close_search(&mut self, cx: &mut Context<Self>) {
        self.nav.search = None;
        cx.notify();
    }

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let Some(c) = &self.conn else { return };
        let Some(search) = &mut self.nav.search else {
            return;
        };
        let text = search.input.read(cx).value().trim().to_string();
        let Some(db) = search.db.clone() else { return };
        if text.chars().count() < catalog::SEARCH_MIN_CHARS {
            let msg = i18n::fmt(
                self.s().search_too_short,
                &[&catalog::SEARCH_MIN_CHARS.to_string()],
            );
            self.set_status(msg, true, cx);
            return;
        }
        search.loading = true;
        let params = c.params.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let d = db.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &d)?;
                    catalog::search(&mut c, &text)
                })
                .await;
            this.update(cx, |this, cx| {
                let Some(search) = &mut this.nav.search else {
                    return;
                };
                search.loading = false;
                search.searched = true;
                match result {
                    Ok(hits) => {
                        log::info(SOURCE, "OBJECT_SEARCH")
                            .ctx("database", db)
                            .ctx("hits", hits.len())
                            .write();
                        search.hits = hits;
                    }
                    Err(e) => {
                        search.hits.clear();
                        this.set_error(&e, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Expands the path to a search hit, loading what is missing, and
    /// selects it.
    fn reveal(&mut self, db: String, hit: SearchHit, allow_load: bool, cx: &mut Context<Self>) {
        if allow_load && !matches!(self.nav.dbs.get(&db), Some(Load::Ready(_))) {
            // Schema oids are known only after loading; reveal again then.
            self.nav.pending_search = Some((db.clone(), hit));
            self.load_db(db, cx);
            return;
        }
        let table = hit.parent.as_ref().unwrap_or(&hit.object);
        let schema_oid = match self.nav.dbs.get(&db) {
            Some(Load::Ready(t)) => t
                .schemas
                .iter()
                .find(|s| s.schema == table.schema)
                .map(|s| s.oid),
            _ => None,
        };
        let n = &mut self.nav;
        for id in [
            nid(&["srv"]),
            nid(&["dbs"]),
            nid(&["db", &db]),
            nid(&["schs", &db]),
        ] {
            n.expanded.insert(id);
        }
        if let Some(oid) = schema_oid {
            n.expanded
                .insert(nid(&["obj", &db, "schema", &oid.to_string()]));
        }
        n.expanded
            .insert(nid(&["kind", &db, &table.schema, kind_key(table.kind)]));
        let target = object_id(&db, &hit.object);
        n.pending = Some(target);
        self.filter_reset(cx);
        if let Some(parent) = &hit.parent {
            let what = match hit.object.kind {
                ObjectKind::Index => ChildKind::Indexes,
                ObjectKind::Trigger => ChildKind::Triggers,
                _ => ChildKind::Constraints,
            };
            self.nav.expanded.insert(object_id(&db, parent));
            self.nav
                .expanded
                .insert(nid(&["ch", &db, &parent.oid.to_string(), child_key(what)]));
            if !self.nav.details.contains_key(&(db.clone(), parent.oid)) {
                self.load_details(db.clone(), parent.oid, cx);
            }
        }
        self.rebuild_nav(cx);
    }

    fn filter_reset(&mut self, cx: &mut Context<Self>) {
        if !self.nav.filter_text.is_empty() {
            self.nav.filter_text.clear();
            // The input's own text is cleared when the window is at hand.
            self.nav.clear_filter_input = true;
        }
        cx.notify();
    }

    /// Runs a context-menu entry or object button.
    pub(crate) fn nav_action(
        &mut self,
        node: Node,
        action: NavAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(db) = node.database() {
            self.select_database(db, cx);
        }
        let db = node.database().map(str::to_string);
        let object = match &node {
            Node::Object { object, .. } => Some(object.clone()),
            _ => None,
        };
        match action {
            NavAction::Refresh => self.refresh_node(&node, window, cx),
            NavAction::QueryTool => {
                if let Some(db) = db.or_else(|| self.selected.clone()) {
                    self.open_query_tab(db, None, false, window, cx);
                }
            }
            NavAction::ViewData => {
                let (Some(db), Some(o)) = (db, object) else {
                    return;
                };
                if o.kind == ObjectKind::View {
                    let sql = script::table_script(Script::Select, &o.schema, &o.name, &[], &[]);
                    self.open_query_tab(db, Some(sql), true, window, cx);
                } else {
                    self.open_table_data(
                        TableInfo {
                            oid: o.oid,
                            schema: o.schema,
                            name: o.name,
                            est_rows: -1,
                            total_bytes: 0,
                        },
                        window,
                        cx,
                    );
                }
            }
            NavAction::CountRows => {
                if let (Some(db), Some(o)) = (db, object) {
                    self.count_rows(db, o, window, cx);
                }
            }
            NavAction::Script(kind) => {
                if let (Some(db), Some(o)) = (db, object) {
                    self.open_script(db, o, Some(kind), window, cx);
                }
            }
            NavAction::CreateScript => {
                let db = db.or_else(|| self.conn.as_ref().map(|c| c.params.dbname.clone()));
                if let (Some(db), Some(o)) = (db, object) {
                    self.open_script(db, o, None, window, cx);
                }
            }
            NavAction::Maintenance(task) => {
                let Some(db) = db else { return };
                let target = match &object {
                    Some(o) if o.kind == ObjectKind::Index => Target::Index {
                        schema: o.schema.clone(),
                        name: o.name.clone(),
                    },
                    Some(o) if o.kind.has_columns() => Target::Table {
                        schema: o.schema.clone(),
                        name: o.name.clone(),
                    },
                    _ => Target::Database,
                };
                self.start_maintenance(db, task, target, window, cx);
            }
            NavAction::Backup => self.start_backup(window, cx),
            NavAction::BackupOptions => self.open_backup_form(cx),
            NavAction::BackupTable => {
                if let Some(o) = object {
                    let options = BackupOptions {
                        tables: vec![(o.schema, o.name)],
                        ..Default::default()
                    };
                    self.start_backup_with(options, window, cx);
                }
            }
            NavAction::Restore => self.pick_restore_file(window, cx),
            NavAction::NewDatabase => self.open_create_form(window, cx),
            NavAction::DropDatabase => self.open_drop_form(window, cx),
            NavAction::Object(Action::RefreshMaterializedView) => {
                if let (Some(db), Some(o)) = (db, object) {
                    self.confirm_refresh_matview(db, o, window, cx);
                }
            }
            NavAction::Object(action) => {
                if let (Some(db), Some(o)) = (db, object) {
                    self.open_object_form(db, o, action, window, cx);
                }
            }
            NavAction::CopyName | NavAction::CopyQualifiedName => {
                let text = match (&node, action) {
                    (Node::Object { object, .. }, NavAction::CopyQualifiedName) => {
                        object.qualified_name()
                    }
                    (Node::Object { object, .. }, _) => object.name.clone(),
                    (Node::Column { column, .. }, _) => column.name.clone(),
                    (Node::Database(db), _) => db.clone(),
                    _ => return,
                };
                self.copy_text(text, window, cx);
            }
            NavAction::CopyUrl => {
                let Some(c) = &self.conn else { return };
                let p = &c.params;
                let db = db.unwrap_or_else(|| p.dbname.clone());
                // Never the password.
                let url = format!(
                    "postgresql://{}@{}:{}/{}",
                    url_part(&p.user),
                    url_part(&p.host),
                    p.port,
                    url_part(&db)
                );
                self.copy_text(url, window, cx);
            }
            NavAction::Search => self.open_search(db, window, cx),
        }
    }

    pub(crate) fn copy_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let msg = i18n::fmt(self.s().copied_text, &[&text]);
        window.push_notification(Notification::info(msg), cx);
    }

    fn count_rows(&mut self, db: String, o: DbObject, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &self.conn else { return };
        let params = c.params.clone();
        let label = format!("{}.{}", o.schema, o.name);
        self.set_status(i18n::fmt(self.s().counting_rows, &[&label]), false, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &db)?;
                    catalog::count_rows(&mut c, &o)
                })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(n) => {
                    let text = i18n::fmt(this.s().row_count, &[&label, &n.to_string()]);
                    this.explorer_row_count(&label, n);
                    window.push_notification(Notification::success(text.clone()), cx);
                    this.set_status(text, false, cx);
                }
                Err(e) => this.set_error(&e, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Opens a query tool with a template (`script`) or the CREATE script.
    fn open_script(
        &mut self,
        db: String,
        o: DbObject,
        script: Option<Script>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = &self.conn else { return };
        let params = c.params.clone();
        let cached = match self.nav.details.get(&(db.clone(), o.oid)) {
            Some(Load::Ready(d)) => Some((
                d.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
                d.primary_key.clone(),
            )),
            _ => None,
        };
        let query_db = db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &db)?;
                    Ok::<_, Error>(match script {
                        None => catalog::ddl(&mut c, &o)?,
                        Some(kind) => {
                            let (cols, key) = match cached {
                                Some(k) => k,
                                None => {
                                    let d = catalog::table_details(&mut c, o.oid)?;
                                    (
                                        d.columns.into_iter().map(|c| c.name).collect(),
                                        d.primary_key,
                                    )
                                }
                            };
                            script::table_script(kind, &o.schema, &o.name, &cols, &key)
                        }
                    })
                })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(sql) => this.open_query_tab(query_db, Some(sql), false, window, cx),
                Err(e) => this.set_error(&e, cx),
            })
            .ok();
        })
        .detach();
    }

    fn confirm_refresh_matview(
        &mut self,
        db: String,
        o: DbObject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = self.s();
        let view = cx.entity().downgrade();
        let title = SharedString::from(i18n::fmt(s.confirm_refresh_matview, &[&o.name]));
        let ok = SharedString::from(s.refresh_matview);
        let cancel = SharedString::from(s.cancel);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, db, o) = (view.clone(), db.clone(), o.clone());
            alert
                .title(title.clone())
                .ok_text(ok.clone())
                .cancel_text(cancel.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (db, o) = (db.clone(), o.clone());
                    view.update(cx, |this, cx| {
                        this.start_object_action(
                            db,
                            o,
                            Action::RefreshMaterializedView,
                            String::new(),
                            None,
                            window,
                            cx,
                        )
                    })
                    .ok();
                    true
                })
        });
    }

    // ---- rendering ----------------------------------------------------

    pub(crate) fn render_nav(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if std::mem::take(&mut self.nav.clear_filter_input) {
            self.nav
                .filter
                .update(cx, |f, cx| f.set_value("", window, cx));
        }
        let s = self.s();
        let busy = self.busy();
        let connected = self.conn.is_some();
        let (muted, border) = (cx.theme().muted_foreground, cx.theme().border);
        let header = h_flex()
            .p_2()
            .gap_1()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(s.browser),
            )
            .child(
                Button::new("nav-search")
                    .xsmall()
                    .ghost()
                    .label(s.search)
                    .tooltip(s.search_tooltip)
                    .disabled(!connected)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_search(None, window, cx)
                    })),
            )
            .child(
                Button::new("nav-refresh")
                    .xsmall()
                    .ghost()
                    .label(s.refresh)
                    .tooltip("F5")
                    .disabled(!connected)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.refresh_node(&Node::Server, window, cx)
                    })),
            );
        let body: AnyElement = match &self.nav.search {
            Some(_) => self.render_search(cx),
            None if !connected => div()
                .flex_1()
                .p_2()
                .text_sm()
                .text_color(muted)
                .child(s.not_connected)
                .into_any_element(),
            None => {
                let view = cx.entity().downgrade();
                let t = tree(&self.nav.tree, |ix, entry, _, _, _| {
                    let chevron = match (entry.is_folder(), entry.is_expanded()) {
                        (true, true) => Some(IconName::ChevronDown),
                        (true, false) => Some(IconName::ChevronRight),
                        _ => None,
                    };
                    let icon = row_icon(&entry.item().id);
                    ListItem::new(ix)
                        .pl(px(4. + entry.depth() as f32 * 14.))
                        .py_0()
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .text_sm()
                                .when(entry.is_disabled(), |d| d.opacity(0.6))
                                .child(
                                    div()
                                        .w(px(14.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .opacity(0.6)
                                        .children(chevron),
                                )
                                .when_some(icon, |row, (icon, color)| {
                                    row.child(div().flex_shrink_0().text_color(color).child(icon))
                                })
                                .child(div().truncate().child(entry.item().label.clone())),
                        )
                })
                .context_menu(move |_, entry, menu, window, cx| {
                    let Some(view) = view.upgrade() else {
                        return menu;
                    };
                    let node = view.read(cx).nav.nodes.get(&entry.item().id).cloned();
                    match node {
                        Some(node) => build_menu(view, node, menu, window, cx),
                        None => menu,
                    }
                });
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .key_context(CONTEXT)
                    .on_action(cx.listener(|this, _: &RefreshTree, window, cx| {
                        let node = this
                            .nav
                            .selected
                            .as_ref()
                            .and_then(|id| this.nav.nodes.get(id))
                            .cloned()
                            .unwrap_or(Node::Server);
                        this.refresh_node(&node, window, cx);
                    }))
                    .child(
                        div()
                            .px_2()
                            .pb_1()
                            .child(Input::new(&self.nav.filter).small().cleanable(true)),
                    )
                    .child(div().flex_1().min_h_0().child(t))
                    .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .child(header)
            .child(body)
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        Button::new("new-db")
                            .small()
                            .label(s.new_database)
                            .disabled(!connected || busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.open_create_form(window, cx)
                            })),
                    )
                    .child(
                        Button::new("restore")
                            .small()
                            .label(s.restore)
                            .disabled(!connected || busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.pick_restore_file(window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_search(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let Some(search) = &self.nav.search else {
            return div().into_any_element();
        };
        let scope = match &search.db {
            Some(db) => i18n::fmt(s.search_in, &[db]),
            None => s.select_database.to_string(),
        };
        let mut list = v_flex()
            .id("search-hits")
            .role(Role::List)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_1()
            .text_sm();
        if search.loading {
            list = list.child(div().p_2().text_color(theme.muted_foreground).child("…"));
        } else if search.searched && search.hits.is_empty() {
            list = list.child(
                div()
                    .p_2()
                    .text_color(theme.muted_foreground)
                    .child(s.search_none),
            );
        }
        let db = search.db.clone().unwrap_or_default();
        for (i, hit) in search.hits.iter().enumerate() {
            let o = &hit.object;
            let path = match &hit.parent {
                Some(p) => format!("{}.{} › {}", o.schema, p.name, kind_name(s, o.kind)),
                None => format!("{} › {}", o.schema, kind_name(s, o.kind)),
            };
            let (hit, db) = (hit.clone(), db.clone());
            list = list.child(
                v_flex()
                    .id(("hit", i))
                    .role(Role::ListItem)
                    .aria_label(o.name.clone())
                    .flex_shrink_0()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|st| st.bg(theme.muted))
                    .child(div().truncate().child(o.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(path),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.close_search(cx);
                        this.reveal(db.clone(), hit.clone(), true, cx);
                    })),
            );
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_1()
            .child(
                h_flex()
                    .px_2()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&search.input).small()))
                    .child(
                        Button::new("search-run")
                            .xsmall()
                            .primary()
                            .label(s.search)
                            .disabled(search.loading || search.db.is_none())
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.run_search(cx)),
                            ),
                    )
                    .child(
                        Button::new("search-close")
                            .xsmall()
                            .ghost()
                            .label("✕")
                            .tooltip(s.close)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.close_search(cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(scope),
            )
            .child(list)
            .into_any_element()
    }
}

/// Percent-encodes what is not safe in a URL part.
fn url_part(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A menu entry that runs `action` on `node`.
fn act(
    view: &Entity<MainView>,
    node: &Node,
    label: &'static str,
    action: NavAction,
    disabled: bool,
) -> PopupMenuItem {
    let (view, node) = (view.clone(), node.clone());
    PopupMenuItem::new(label)
        .disabled(disabled)
        .on_click(move |_, window, cx| {
            let node = node.clone();
            view.update(cx, |this, cx| this.nav_action(node, action, window, cx));
        })
}

/// The context menu of `node`.
fn build_menu(
    view: Entity<MainView>,
    node: Node,
    mut menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (s, busy, tools_ok) = {
        let v = view.read(cx);
        (v.s(), v.busy(), v.tools_problem().is_none())
    };
    let a = |label, action| act(&view, &node, label, action, false);
    let guarded = |label, action, off: bool| act(&view, &node, label, action, busy || off);
    match &node {
        Node::Placeholder => return menu,
        Node::Server | Node::Databases => {
            menu = menu
                .item(a(s.refresh, NavAction::Refresh))
                .item(a(s.query_tool, NavAction::QueryTool))
                .separator()
                .item(guarded(s.new_database, NavAction::NewDatabase, false))
                .item(guarded(s.restore, NavAction::Restore, !tools_ok))
                .separator()
                .item(a(s.copy_url, NavAction::CopyUrl));
        }
        Node::Roles
        | Node::Tablespaces
        | Node::Kind(_)
        | Node::Schemas(_)
        | Node::Extensions(_) => {
            menu = menu.item(a(s.refresh, NavAction::Refresh));
        }
        Node::Children { .. } => {
            menu = menu.item(a(s.refresh, NavAction::Refresh));
        }
        Node::Database(_) => {
            menu = menu
                .item(a(s.query_tool, NavAction::QueryTool))
                .item(a(s.search_objects, NavAction::Search))
                .item(a(s.refresh, NavAction::Refresh))
                .separator()
                .item(guarded(s.backup, NavAction::Backup, !tools_ok))
                .item(guarded(
                    s.backup_options,
                    NavAction::BackupOptions,
                    !tools_ok,
                ))
                .item(guarded(s.restore, NavAction::Restore, !tools_ok));
            menu = with_maintenance(menu, &view, &node, s, busy, window, cx)
                .separator()
                .item(a(s.copy_name, NavAction::CopyName))
                .item(a(s.copy_url, NavAction::CopyUrl))
                .separator()
                .item(guarded(s.drop, NavAction::DropDatabase, false).danger());
        }
        Node::Column { .. } => {
            menu = menu
                .item(a(s.copy_name, NavAction::CopyName))
                .item(a(s.refresh, NavAction::Refresh));
        }
        Node::Object { object, .. } => {
            let kind = object.kind;
            if kind.has_columns() {
                menu = menu
                    .item(a(s.view_data, NavAction::ViewData))
                    .item(a(s.count_rows, NavAction::CountRows));
            }
            if kind != ObjectKind::Role && kind != ObjectKind::Tablespace {
                menu = menu.item(a(s.query_tool, NavAction::QueryTool));
            }
            let scripts = {
                let (view, node) = (view.clone(), node.clone());
                let has_columns = kind.has_columns();
                menu.submenu(s.scripts, window, cx, move |mut m, _, _| {
                    m = m.item(act(&view, &node, "CREATE", NavAction::CreateScript, false));
                    if has_columns {
                        for sc in Script::ALL {
                            if kind == ObjectKind::Table || sc == Script::Select {
                                m = m.item(act(
                                    &view,
                                    &node,
                                    sc.label(),
                                    NavAction::Script(sc),
                                    false,
                                ));
                            }
                        }
                    }
                    m
                })
            };
            menu = scripts.item(a(s.refresh, NavAction::Refresh));
            match kind {
                ObjectKind::Table | ObjectKind::MaterializedView => {
                    menu = with_maintenance(menu.separator(), &view, &node, s, busy, window, cx);
                    if kind == ObjectKind::Table {
                        menu =
                            menu.item(guarded(s.backup_table, NavAction::BackupTable, !tools_ok));
                    }
                }
                ObjectKind::Index => {
                    menu = menu.separator().item(guarded(
                        "REINDEX",
                        NavAction::Maintenance(Task::Reindex),
                        false,
                    ));
                }
                _ => {}
            }
            if objops::supports(kind, Action::RefreshMaterializedView) {
                menu = menu.item(guarded(
                    s.refresh_matview,
                    NavAction::Object(Action::RefreshMaterializedView),
                    false,
                ));
            }
            menu = menu
                .separator()
                .item(a(s.copy_name, NavAction::CopyName))
                .item(a(s.copy_qualified_name, NavAction::CopyQualifiedName));
            let truncate = Action::Truncate {
                cascade: false,
                restart_identity: false,
            };
            let drop = Action::Drop { cascade: false };
            let mut danger = Vec::new();
            if objops::supports(kind, truncate) {
                danger.push(guarded(s.truncate, NavAction::Object(truncate), false).danger());
            }
            if objops::supports(kind, drop) {
                danger.push(guarded(s.drop, NavAction::Object(drop), false).danger());
            }
            if !danger.is_empty() {
                menu = menu.separator();
                for item in danger {
                    menu = menu.item(item);
                }
            }
        }
    }
    menu
}

/// Adds the VACUUM (ANALYZE) / ANALYZE / REINDEX submenu.
fn with_maintenance(
    menu: PopupMenu,
    view: &Entity<MainView>,
    node: &Node,
    s: &'static S,
    busy: bool,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (view, node) = (view.clone(), node.clone());
    menu.submenu(s.maintenance, window, cx, move |mut m, _, _| {
        for t in [Task::VacuumAnalyze, Task::Analyze, Task::Reindex] {
            m = m.item(act(
                &view,
                &node,
                t.label(),
                NavAction::Maintenance(t),
                busy,
            ));
        }
        m
    })
}
