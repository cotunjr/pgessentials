//! UI strings, one table per language, plus rendering of core errors.

use pgessentials_core::Error;
use pgessentials_core::console::Rejection;
use pgessentials_core::error::ArchiveProblem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Tr,
}

impl Lang {
    /// From a saved choice (`"en"`/`"tr"`), else the OS locale.
    pub fn detect(saved: Option<&str>) -> Self {
        let code = saved
            .map(str::to_string)
            .or_else(sys_locale::get_locale)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if code.starts_with("tr") {
            Lang::Tr
        } else {
            Lang::En
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Tr => "tr",
        }
    }

    pub fn s(self) -> &'static S {
        match self {
            Lang::En => &EN,
            Lang::Tr => &TR,
        }
    }

    pub fn is_tr(self) -> bool {
        self == Lang::Tr
    }
}

/// Tells gpui-component which language to use for its own strings
/// (it falls back to English for languages it does not ship).
pub fn apply_component_locale(lang: Lang) {
    gpui_kit::component::set_locale(lang.code());
}

macro_rules! strings {
    ($($key:ident: $en:expr, $tr:expr;)*) => {
        pub struct S { $(pub $key: &'static str,)* }
        pub static EN: S = S { $($key: $en,)* };
        pub static TR: S = S { $($key: $tr,)* };
    };
}

strings! {
    host: "Host", "Sunucu";
    port: "Port", "Port";
    user: "User", "Kullanıcı";
    password: "Password", "Parola";
    database: "Database", "Veritabanı";
    connect: "Connect", "Bağlan";
    ssl: "SSL", "SSL";
    saved_servers: "Saved servers", "Kayıtlı sunucular";
    server_name: "Name", "Ad";
    save: "Save", "Kaydet";
    delete: "Delete", "Sil";
    server_name_required: "Enter a name to save the server.", "Sunucuyu kaydetmek için bir ad girin.";
    server_saved: "{0} saved.", "{0} kaydedildi.";
    server_removed: "Removed {0}.", "{0} silindi.";
    disconnect: "Disconnect", "Bağlantıyı kes";
    connecting: "Connecting…", "Bağlanıyor…";
    connected_to: "Connected: {0} (PostgreSQL {1})", "Bağlı: {0} (PostgreSQL {1})";
    not_connected: "Not connected", "Bağlı değil";
    databases: "Databases", "Veritabanları";
    refresh: "Refresh", "Yenile";
    size: "Size", "Boyut";
    sessions: "Sessions", "Oturum";
    owner: "Owner", "Sahip";
    encoding: "Encoding", "Kodlama";
    overview: "Overview", "Genel";
    select_database: "Select a database on the left.", "Soldan bir veritabanı seçin.";
    no_databases: "No databases.", "Veritabanı yok.";
    unknown: "unknown", "bilinmiyor";
    tools: "Client tools", "İstemci araçları";
    tools_none: "pg_dump/psql not found: backup and restore are disabled. Choose the PostgreSQL bin folder.",
        "pg_dump/psql bulunamadı: yedek ve geri yükleme kapalı. PostgreSQL bin klasörünü seçin.";
    tools_too_old: "Client tools {0} are older than the server ({1}). Backup and restore need version {1} or newer.",
        "İstemci araçları {0}, sunucudan ({1}) eski. Yedek ve geri yükleme için {1} veya daha yeni sürüm gerekir.";
    choose_folder: "Choose folder…", "Klasör seç…";
    tools_folder_invalid: "No pg_dump/psql in that folder.", "Bu klasörde pg_dump/psql yok.";
    open_log: "Open log", "Logu aç";
    password_prompt: "The server asks for a password. Enter it and connect again.",
        "Sunucu parola istiyor. Parolayı girip yeniden bağlanın.";
    backup: "Back up", "Yedek al";
    backup_folder: "Backup folder", "Yedek klasörü";
    backup_options: "Back up with options…", "Seçenekli yedek…";
    backup_full: "Schema and data", "Şema ve veri";
    backup_schema_only: "Schema only", "Yalnız şema";
    backup_data_only: "Data only", "Yalnız veri";
    all_tables: "All tables", "Tüm tablolar";
    backup_folder_from_db: "set by the database", "veritabanından alınır";
    change: "Change…", "Değiştir…";
    cancel: "Cancel", "İptal";
    backup_done: "Backup saved: {0} ({1})", "Yedek kaydedildi: {0} ({1})";
    show_in_folder: "Show in folder", "Klasörde göster";
    phase_preparing: "Preparing…", "Hazırlanıyor…";
    phase_dumping: "pg_dump is writing the backup…", "pg_dump yedeği yazıyor…";
    phase_zipping: "Compressing…", "Sıkıştırılıyor…";
    phase_verifying: "Verifying the archive…", "Arşiv doğrulanıyor…";
    phase_extracting: "Extracting…", "Açılıyor…";
    phase_loading: "Loading into a temporary database…", "Geçici veritabanına yükleniyor…";
    phase_validating: "Validating…", "Doğrulanıyor…";
    phase_swapping: "Swapping databases…", "Veritabanları değiştiriliyor…";
    phase_vacuuming: "VACUUM is running…", "VACUUM çalışıyor…";
    phase_analyzing: "ANALYZE is running…", "ANALYZE çalışıyor…";
    phase_reindexing: "REINDEX is running…", "REINDEX çalışıyor…";
    maintenance: "Maintenance", "Bakım";
    maintenance_done: "{0} finished: {1}", "{0} tamamlandı: {1}";
    phase_dropping: "Dropping…", "Siliniyor…";
    restore: "Restore…", "Geri yükle…";
    restore_title: "Restore", "Geri yükleme";
    file: "File", "Dosya";
    format_zip: "{0} in a zip ({1} SQL)", "zip içinde {0} ({1} SQL)";
    format_custom: "pg_dump custom format", "pg_dump özel biçimi";
    format_plain: "plain SQL", "düz SQL";
    restore_as_new: "As a new database", "Yeni veritabanı olarak";
    restore_replace: "Replace {0}", "{0} yerine";
    new_name: "New database name", "Yeni veritabanı adı";
    type_to_confirm: "Type {0} to confirm", "Onay için {0} yazın";
    replace_note: "The file is loaded into a temporary database first. Only if that succeeds, {0} is renamed to {0}_old_<time> and kept, and the restored copy takes its name. Its sessions are disconnected.",
        "Dosya önce geçici bir veritabanına yüklenir. Bu başarılı olursa {0}, {0}_old_<zaman> adıyla saklanır ve geri yüklenen kopya onun adını alır. Bağlı oturumlar kesilir.";
    start_restore: "Start restore", "Geri yüklemeyi başlat";
    restore_done_new: "Restored as {0}; tables: {1}.", "{0} olarak geri yüklendi; tablo sayısı: {1}.";
    restore_done_replace: "{0} restored; tables: {1}. The previous database is kept as {2}; drop it when you no longer need it.",
        "{0} geri yüklendi; tablo sayısı: {1}. Önceki veritabanı {2} adıyla saklandı; gerek kalmayınca silebilirsiniz.";
    new_database: "New database…", "Yeni veritabanı…";
    create_title: "New database", "Yeni veritabanı";
    create: "Create", "Oluştur";
    name_rule: "Lower-case letters, digits and _; starts with a letter or _.",
        "Küçük harf, rakam ve _; harf veya _ ile başlar.";
    created: "Database {0} created.", "{0} veritabanı oluşturuldu.";
    drop: "Drop…", "Sil…";
    drop_title: "Drop {0}", "{0} silinecek";
    sessions_title: "Connected sessions", "Bağlı oturumlar";
    no_sessions: "No other sessions.", "Başka oturum yok.";
    sessions_forced: "These sessions are disconnected when the database is dropped.",
        "Veritabanı silinince bu oturumlar kesilir.";
    local_socket: "local", "yerel";
    guarded_running: "Close these programs first: {0}", "Önce şu programları kapatın: {0}";
    backup_first: "Back up first (recommended)", "Önce yedek al (önerilir)";
    no_backup_warning: "Without a backup this cannot be undone.", "Yedek olmadan bu işlem geri alınamaz.";
    drop_button: "Drop database", "Veritabanını sil";
    dropped: "{0} dropped.", "{0} silindi.";
    dropped_with_backup: "{0} dropped. Backup: {1}", "{0} silindi. Yedek: {1}";
    tables_tab: "Tables", "Tablolar";
    no_tables: "No tables.", "Tablo yok.";
    select_table: "Select a table.", "Bir tablo seçin.";
    rows_est: "~{0} rows", "~{0} satır";
    filter: "Filter", "Süz";
    apply: "Apply", "Uygula";
    clear: "Clear", "Temizle";
    prev_page: "Previous", "Önceki";
    next_page: "Next", "Sonraki";
    page_n: "Page {0}", "Sayfa {0}";
    copy_csv: "Copy page as CSV", "Sayfayı CSV kopyala";
    copied_rows: "{0} rows copied as CSV.", "{0} satır CSV olarak kopyalandı.";
    null: "NULL", "NULL";
    bytes_n: "{0} bytes", "{0} bayt";
    detail_hint: "Click a cell to see its full value.", "Tam değeri görmek için bir hücreye tıklayın.";
    read_only: "read-only", "salt okunur";
    sql_tab: "SQL", "SQL";
    objects_tab: "Object", "Nesne";
    kind_tables: "Tables", "Tablolar";
    kind_views: "Views", "Görünümler";
    kind_matviews: "Materialized views", "Somut görünümler";
    kind_functions: "Functions", "Fonksiyonlar";
    kind_sequences: "Sequences", "Sequence'lar";
    kind_indexes: "Indexes", "Indexler";
    select_object: "Select an object in the tree on the left.", "Soldaki ağaçtan bir nesne seçin.";
    kind_types: "Types", "Tipler";
    kind_triggers: "Triggers", "Trigger'lar";
    kind_partitions: "Partitions", "Bölümler";
    kind_schemas: "Schemas", "Şemalar";
    kind_extensions: "Extensions", "Eklentiler";
    kind_roles: "Login/Group roles", "Giriş/Grup rolleri";
    kind_tablespaces: "Tablespaces", "Tablespace'ler";
    one_table: "Table", "Tablo";
    one_view: "View", "Görünüm";
    one_matview: "Materialized view", "Somut görünüm";
    one_function: "Function", "Fonksiyon";
    one_sequence: "Sequence", "Sequence";
    one_type: "Type", "Tip";
    one_index: "Index", "Index";
    one_constraint: "Constraint", "Kısıt";
    one_trigger: "Trigger", "Trigger";
    one_schema: "Schema", "Şema";
    one_extension: "Extension", "Eklenti";
    one_role: "Role", "Rol";
    one_tablespace: "Tablespace", "Tablespace";
    one_column: "Column", "Sütun";
    browser: "Browser", "Gezgin";
    filter_tree: "Filter loaded objects…", "Yüklü nesnelerde süz…";
    load_failed: "Could not load", "Yüklenemedi";
    search: "Search", "Ara";
    search_tooltip: "Search objects (Alt+Shift+S)", "Nesne ara (Alt+Shift+S)";
    search_objects: "Search objects…", "Nesne ara…";
    search_placeholder: "Name contains…", "Ad şunu içersin…";
    search_in: "In database {0}", "{0} veritabanında";
    search_none: "Nothing found.", "Bir şey bulunamadı.";
    search_too_short: "Type at least {0} characters.", "En az {0} karakter yazın.";
    close: "Close", "Kapat";
    query_tool: "Query tool", "Sorgu aracı";
    new_query_tooltip: "New query tool (Alt+Shift+Q)", "Yeni sorgu aracı (Alt+Shift+Q)";
    no_query_tabs: "No query tool open. Use + or a database's context menu.",
        "Açık sorgu aracı yok. + düğmesini ya da veritabanının sağ tık menüsünü kullanın.";
    tab_in_transaction: "{0} has an open transaction; commit or roll it back before closing.",
        "{0} üzerinde açık transaction var; kapatmadan önce kaydedin ya da geri alın.";
    view_data: "View data", "Veriyi göster";
    count_rows: "Count rows", "Satırları say";
    counting_rows: "Counting the rows of {0}…", "{0} satırları sayılıyor…";
    row_count: "{0}: {1} rows", "{0}: {1} satır";
    rows_exact: "Exact row count: {0}", "Kesin satır sayısı: {0}";
    scripts: "Scripts", "Betikler";
    create_script: "CREATE script", "CREATE betiği";
    open_in_query_tool: "Open in query tool", "Sorgu aracında aç";
    copy: "Copy", "Kopyala";
    copy_name: "Copy name", "Adı kopyala";
    copy_qualified_name: "Copy qualified name", "Tam adı kopyala";
    copy_url: "Copy connection URL", "Bağlantı URL'sini kopyala";
    copied_text: "Copied: {0}", "Kopyalandı: {0}";
    backup_table: "Back up table", "Tabloyu yedekle";
    refresh_matview: "Refresh materialized view", "Somut görünümü yenile";
    confirm_refresh_matview: "Refresh materialized view {0}? It locks the view while it runs.",
        "{0} somut görünümü yenilensin mi? Çalışırken görünüm kilitlenir.";
    matview_refreshed: "{0} refreshed.", "{0} yenilendi.";
    truncate: "Truncate…", "Boşalt (TRUNCATE)…";
    truncate_title: "Truncate {0}", "{0} boşaltılacak";
    truncate_button: "Truncate", "Boşalt";
    drop_object_title: "Drop {0}", "{0} silinecek";
    object_dropped: "{0} dropped.", "{0} silindi.";
    object_truncated: "{0} truncated.", "{0} boşaltıldı.";
    cascade: "CASCADE: also drop or empty the objects that depend on it",
        "CASCADE: ona bağlı nesneler de silinsin/boşaltılsın";
    cascade_warning: "Dependent objects will be affected too; see the Dependents panel.",
        "Bağlı nesneler de etkilenir; Bağımlılar panelinden bakın.";
    restart_identity: "Restart identity sequences", "Kimlik (identity) sayaçlarını sıfırla";
    backup_table_first: "Back up the table first", "Önce tabloyu yedekle";
    phase_truncating: "TRUNCATE is running…", "TRUNCATE çalışıyor…";
    phase_refreshing: "REFRESH MATERIALIZED VIEW is running…", "REFRESH MATERIALIZED VIEW çalışıyor…";
    properties: "Properties", "Özellikler";
    statistics: "Statistics", "İstatistikler";
    dependencies: "Dependencies", "Bağımlılıklar";
    dependents: "Dependents", "Bağımlılar";
    nothing_to_show: "Nothing to show.", "Gösterilecek bir şey yok.";
    kind: "Type", "Tür";
    name: "Name", "Ad";
    restriction: "Restriction", "Kısıtlama";
    columns: "Columns", "Sütunlar";
    constraints: "Constraints", "Kısıtlar";
    server_tab: "Server", "Sunucu";
    application: "Application", "Uygulama";
    client: "Client", "İstemci";
    state: "State", "Durum";
    wait: "Wait", "Bekleme";
    duration: "Running", "Süre";
    blocked_by: "Blocked by", "Engelleyen";
    query: "Query", "Sorgu";
    locks: "Locks", "Kilitler";
    lock_granted: "held", "alındı";
    lock_waiting: "waiting", "bekliyor";
    cancel_query: "Cancel query", "Sorguyu iptal et";
    terminate_session: "Terminate session", "Oturumu sonlandır";
    confirm_cancel_query: "Cancel the query of PID {0}?", "PID {0} sorgusu iptal edilsin mi?";
    confirm_terminate: "Terminate PID {0}?", "PID {0} sonlandırılsın mı?";
    yes: "Yes", "Evet";
    no: "No", "Hayır";
    query_cancelled: "Query of PID {0} cancelled.", "PID {0} sorgusu iptal edildi.";
    session_terminated: "PID {0} terminated.", "PID {0} sonlandırıldı.";
    session_gone: "PID {0} no longer exists.", "PID {0} artık yok.";
    run_sql: "Run", "Çalıştır";
    explain: "Explain", "Planı göster";
    explain_analyze: "Explain analyze", "Çalıştırıp planla";
    history: "History ({0})", "Geçmiş ({0})";
    history_empty: "Empty", "Boş";
    tx_open: "{0}: transaction open", "{0}: transaction açık";
    tx_failed: "{0}: transaction failed", "{0}: transaction hatalı";
    commit: "Commit", "Kaydet (COMMIT)";
    rollback: "Rollback", "Geri al (ROLLBACK)";
    result_n: "Result {0}", "Sonuç {0}";
    copy_result_csv: "Copy as CSV", "CSV olarak kopyala";
    export_csv: "Export CSV…", "CSV dışa aktar…";
    exported_rows: "{0} rows saved to {1}", "{0} satır kaydedildi: {1}";
    rejected_not_single: "EXPLAIN takes one statement; the text has {0}. Select one of them.",
        "EXPLAIN tek ifade alır; metinde {0} ifade var. Birini seçin.";
    rows_first: "(first {0} of {1} rows)", "({1} satırın ilk {0} tanesi)";
    error_at: "Error: {0}", "Hata: {0}";
    sqlstate_position: "SQLSTATE {0}, position {1}", "SQLSTATE {0}, konum {1}";
    sqlstate_only: "SQLSTATE {0}", "SQLSTATE {0}";
    rejected_empty: "Nothing to run.", "Çalıştırılacak bir şey yok.";
    rejected_meta: "{0} is a psql command and does not work here.", "{0} bir psql komutudur, burada çalışmaz.";
    meta_suggestion: "Use this query instead:", "Bunun yerine şu sorguyu kullanın:";
}

/// Replaces `{0}`, `{1}`, ... with `args`.
pub fn fmt(template: &str, args: &[&str]) -> String {
    let mut out = template.to_string();
    for (i, a) in args.iter().enumerate() {
        out = out.replace(&format!("{{{i}}}"), a);
    }
    out
}

/// The label of a catalog property or statistic key; unknown keys show as-is.
pub fn prop_label(lang: Lang, key: &'static str) -> &'static str {
    let (en, tr) = match key {
        "oid" => ("OID", "OID"),
        "owner" => ("Owner", "Sahip"),
        "tablespace" => ("Tablespace", "Tablespace"),
        "unlogged" => ("Unlogged", "Log'suz (unlogged)"),
        "partitioned" => ("Partitioned", "Bölümlenmiş"),
        "row_security" => ("Row level security", "Satır düzeyi güvenlik"),
        "acl" => ("Privileges", "Yetkiler"),
        "comment" => ("Comment", "Açıklama"),
        "table" => ("Table", "Tablo"),
        "access_method" => ("Access method", "Erişim yöntemi"),
        "unique" => ("Unique", "Benzersiz"),
        "primary" => ("Primary key", "Birincil anahtar"),
        "valid" => ("Valid", "Geçerli"),
        "definition" => ("Definition", "Tanım"),
        "routine_kind" => ("Kind", "Tür"),
        "language" => ("Language", "Dil"),
        "arguments" => ("Arguments", "Argümanlar"),
        "returns" => ("Returns", "Dönüş"),
        "volatility" => ("Volatility", "Oynaklık"),
        "security_definer" => ("Security definer", "Security definer"),
        "strict" => ("Strict", "Strict"),
        "type_kind" => ("Kind", "Tür"),
        "constraint_kind" => ("Kind", "Tür"),
        "deferrable" => ("Deferrable", "Ertelenebilir"),
        "validated" => ("Validated", "Doğrulanmış"),
        "enabled" => ("Enabled", "Etkin"),
        "version" => ("Version", "Sürüm"),
        "schema" => ("Schema", "Şema"),
        "relocatable" => ("Relocatable", "Taşınabilir"),
        "can_login" => ("Can log in", "Giriş yapabilir"),
        "superuser" => ("Superuser", "Süper kullanıcı"),
        "create_db" => ("Can create databases", "Veritabanı oluşturabilir"),
        "create_role" => ("Can create roles", "Rol oluşturabilir"),
        "inherit" => ("Inherits privileges", "Yetkileri devralır"),
        "replication" => ("Replication", "Replikasyon"),
        "connection_limit" => ("Connection limit", "Bağlantı sınırı"),
        "valid_until" => ("Valid until", "Geçerlilik sonu"),
        "member_of" => ("Member of", "Üyesi olduğu roller"),
        "location" => ("Location", "Konum"),
        "size" => ("Size", "Boyut"),
        "rows_estimate" => ("Rows (estimate)", "Satır (tahmini)"),
        "live_tuples" => ("Live tuples", "Canlı satır"),
        "dead_tuples" => ("Dead tuples", "Ölü satır"),
        "seq_scans" => ("Sequential scans", "Sıralı tarama"),
        "seq_tuples_read" => (
            "Tuples read by sequential scans",
            "Sıralı taramada okunan satır",
        ),
        "index_scans" => ("Index scans", "Index taraması"),
        "tuples_inserted" => ("Tuples inserted", "Eklenen satır"),
        "tuples_updated" => ("Tuples updated", "Güncellenen satır"),
        "tuples_deleted" => ("Tuples deleted", "Silinen satır"),
        "tuples_hot_updated" => ("Tuples HOT updated", "HOT güncellenen satır"),
        "last_vacuum" => ("Last vacuum", "Son vacuum"),
        "last_autovacuum" => ("Last autovacuum", "Son autovacuum"),
        "last_analyze" => ("Last analyze", "Son analyze"),
        "last_autoanalyze" => ("Last autoanalyze", "Son autoanalyze"),
        "vacuum_count" => ("Vacuum count", "Vacuum sayısı"),
        "autovacuum_count" => ("Autovacuum count", "Autovacuum sayısı"),
        "analyze_count" => ("Analyze count", "Analyze sayısı"),
        "autoanalyze_count" => ("Autoanalyze count", "Autoanalyze sayısı"),
        "table_size" => ("Table size", "Tablo boyutu"),
        "indexes_size" => ("Indexes size", "Index boyutu"),
        "total_size" => ("Total size", "Toplam boyut"),
        "index_tuples_read" => ("Index entries read", "Okunan index girdisi"),
        "index_tuples_fetched" => ("Tuples fetched", "Getirilen satır"),
        "calls" => ("Calls", "Çağrı"),
        "total_ms" => ("Total time (ms)", "Toplam süre (ms)"),
        "self_ms" => ("Self time (ms)", "Kendi süresi (ms)"),
        "last_value" => ("Last value", "Son değer"),
        "type" => ("Data type", "Veri tipi"),
        "not_null" => ("Not null", "Boş olamaz"),
        "default" => ("Default", "Varsayılan"),
        "identity" => ("Identity", "Kimlik (identity)"),
        "generated" => ("Generated", "Hesaplanan"),
        other => (other, other),
    };
    if lang.is_tr() { tr } else { en }
}

/// A user-facing message for a core error.
pub fn error_text(lang: Lang, e: &Error) -> String {
    let tr = lang.is_tr();
    let pick = |en: &str, trs: &str| if tr { trs.to_string() } else { en.to_string() };
    match e {
        Error::InvalidName => pick(
            "Invalid name. Use lower-case letters, digits and _, starting with a letter or _ (max 63).",
            "Geçersiz ad. Küçük harf, rakam ve _ kullanın; harf veya _ ile başlasın (en çok 63).",
        ),
        Error::DatabaseExists(n) => {
            if tr {
                format!("{n} veritabanı zaten var.")
            } else {
                format!("Database {n} already exists.")
            }
        }
        Error::DatabaseNotFound(n) => {
            if tr {
                format!("{n} veritabanı yok.")
            } else {
                format!("Database {n} does not exist.")
            }
        }
        Error::NameMismatch => pick("The typed name does not match.", "Yazılan ad eşleşmiyor."),
        Error::PasswordRequired => {
            pick("The server asks for a password.", "Sunucu parola istiyor.")
        }
        Error::BadPassword => pick("Wrong password (28P01).", "Parola hatalı (28P01)."),
        Error::Unreachable { host, port, .. } => {
            if tr {
                format!(
                    "{host}:{port} sunucusuna ulaşılamadı. Olası nedenler: PostgreSQL servisi durmuş, güvenlik duvarı engelliyor ya da pg_hba.conf bu bağlantıya izin vermiyor."
                )
            } else {
                format!(
                    "Cannot reach {host}:{port}. Likely causes: the PostgreSQL service is stopped, a firewall blocks the port, or pg_hba.conf does not allow this connection."
                )
            }
        }
        Error::Postgres {
            code,
            message,
            position,
        } => {
            let pos = position
                .map(|p| {
                    if tr {
                        format!(", konum {p}")
                    } else {
                        format!(", position {p}")
                    }
                })
                .unwrap_or_default();
            format!("{message} (SQLSTATE {code}{pos})")
        }
        Error::Connection(m) => {
            if tr {
                format!("Bağlantı hatası: {m}")
            } else {
                format!("Connection error: {m}")
            }
        }
        Error::ToolsMissing => lang.s().tools_none.to_string(),
        Error::ToolsTooOld { tools, server } => fmt(
            lang.s().tools_too_old,
            &[&tools.to_string(), &server.to_string()],
        ),
        Error::ToolFailed {
            tool,
            code,
            stderr_tail,
        } => {
            let code = code.map(|c| c.to_string()).unwrap_or_else(|| "-".into());
            if tr {
                format!("{tool} başarısız oldu (çıkış kodu {code}).\n{stderr_tail}")
            } else {
                format!("{tool} failed (exit code {code}).\n{stderr_tail}")
            }
        }
        Error::Cancelled => pick("Cancelled.", "İptal edildi."),
        Error::NotEnoughSpace {
            path,
            needed,
            available,
        } => {
            let need = pgessentials_core::dblist::format_size(*needed as i64);
            let have = pgessentials_core::dblist::format_size(*available as i64);
            if tr {
                format!(
                    "{} konumunda yeterli boş alan yok: {need} gerekli, {have} boş.",
                    path.display()
                )
            } else {
                format!(
                    "Not enough free space in {}: {need} needed, {have} free.",
                    path.display()
                )
            }
        }
        Error::Archive(p) => archive_text(lang, p),
        Error::RestoreEmpty => pick(
            "The restored database has no tables; it was removed and nothing was replaced.",
            "Geri yüklenen veritabanında tablo yok; silindi ve hiçbir şey değiştirilmedi.",
        ),
        Error::SwapFailed { target, message } => {
            if tr {
                format!("Takas başarısız; {target} değişmedi: {message}")
            } else {
                format!("Swap failed; {target} is unchanged: {message}")
            }
        }
        Error::SwapRevertFailed { old, message } => {
            if tr {
                format!(
                    "Takas başarısız ve geri alınamadı. Asıl veritabanı şimdi {old} adında: {message}"
                )
            } else {
                format!(
                    "Swap failed and could not be reverted. The original database is now named {old}: {message}"
                )
            }
        }
        Error::SqlRejected(r) => rejection_text(lang, r),
        Error::Busy => pick("Another operation is running.", "Başka bir işlem sürüyor."),
        Error::ObjectNotFound(n) => {
            if tr {
                format!("{n} artık yok ya da adı değişmiş. Ağacı yenileyin.")
            } else {
                format!("{n} no longer exists or was renamed. Refresh the tree.")
            }
        }
        Error::Unsupported => pick(
            "This is not supported for this object.",
            "Bu nesne için desteklenmiyor.",
        ),
        Error::Io { context, source } => format!("{context}: {source}"),
    }
}

/// Why the SQL console refused a text, with a suggested query for psql commands.
pub fn rejection_text(lang: Lang, r: &Rejection) -> String {
    let s = lang.s();
    match r {
        Rejection::Empty => s.rejected_empty.to_string(),
        Rejection::MetaCommand {
            command,
            suggestion,
        } => {
            let mut t = fmt(s.rejected_meta, &[command]);
            if let Some(q) = suggestion {
                t.push_str(&format!("\n{}\n{q}", s.meta_suggestion));
            }
            t
        }
        Rejection::Rule(text) => text.get(lang.is_tr()).to_string(),
        Rejection::NotSingleStatement(n) => fmt(s.rejected_not_single, &[&n.to_string()]),
    }
}

fn archive_text(lang: Lang, p: &ArchiveProblem) -> String {
    let tr = lang.is_tr();
    match p {
        ArchiveProblem::NotZip => if tr {
            "Dosya geçerli bir zip değil."
        } else {
            "The file is not a valid zip."
        }
        .into(),
        ArchiveProblem::NoEntries => if tr { "Zip boş." } else { "The zip is empty." }.into(),
        ArchiveProblem::MultipleEntries(n) => {
            if tr {
                format!("Zip içinde {n} dosya var; tam olarak bir .sql dosyası olmalı.")
            } else {
                format!("The zip contains {n} entries; it must contain exactly one .sql file.")
            }
        }
        ArchiveProblem::NotSql(name) => {
            if tr {
                format!("Zip içindeki {name} bir .sql dosyası değil.")
            } else {
                format!("{name} in the zip is not a .sql file.")
            }
        }
        ArchiveProblem::EmptyEntry(name) => {
            if tr {
                format!("Zip içindeki {name} boş.")
            } else {
                format!("{name} in the zip is empty.")
            }
        }
        ArchiveProblem::VerifyFailed => if tr {
            "Arşiv doğrulanamadı."
        } else {
            "The archive could not be verified."
        }
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders() {
        assert_eq!(fmt("{0} and {1} and {0}", &["a", "b"]), "a and b and a");
    }

    #[test]
    fn detect_language() {
        assert_eq!(Lang::detect(Some("tr")), Lang::Tr);
        assert_eq!(Lang::detect(Some("tr-TR")), Lang::Tr);
        assert_eq!(Lang::detect(Some("en-US")), Lang::En);
    }

    #[test]
    fn turkish_text_is_utf8() {
        assert!(TR.user.contains('ı'));
        assert!(error_text(Lang::Tr, &Error::Cancelled).contains('İ'));
    }
}
