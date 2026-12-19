//! Server settings window covering every tab of the official client:
//! General, Roles, Emojis, Storage, Rate Limits, Users, Invites, Updates,
//! Metrics, Plugins and Channels & Categories (with permission overrides).

use std::collections::{HashMap, HashSet};

use eframe::egui;
use serde_json::{json, Map, Value};
use sharkord_core::model::Channel;
use sharkord_core::state::ClientState;
use tokio::sync::mpsc::UnboundedSender;

use crate::icons::{nav_row, LineIcon, NavIcon};
use crate::images::{self, ImageCache};
use crate::worker::UiCommand;

const MARKETPLACE_URL: &str =
    "https://raw.githubusercontent.com/Sharkord/plugins/refs/heads/main/plugins.json?raw=true";

const BG: egui::Color32 = egui::Color32::from_rgb(49, 51, 56);
const SIDEBAR: egui::Color32 = egui::Color32::from_rgb(43, 45, 49);
const BORDER: egui::Color32 = egui::Color32::from_rgb(63, 65, 71);
const TEXT: egui::Color32 = egui::Color32::from_rgb(242, 243, 245);
const MUTED: egui::Color32 = egui::Color32::from_rgb(148, 155, 164);
const BLURPLE: egui::Color32 = egui::Color32::from_rgb(88, 101, 242);
const WHITE: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
const RED: egui::Color32 = egui::Color32::from_rgb(218, 55, 60);
const RED_BG: egui::Color32 = egui::Color32::from_rgb(74, 40, 42);
const GREEN: egui::Color32 = egui::Color32::from_rgb(110, 200, 130);
const WARN: egui::Color32 = egui::Color32::from_rgb(230, 170, 80);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AdminTab {
    General,
    Roles,
    Emojis,
    Storage,
    RateLimits,
    Users,
    Invites,
    Updates,
    Metrics,
    Plugins,
    Channels,
}

impl AdminTab {
    const ALL: [AdminTab; 11] = [
        AdminTab::General,
        AdminTab::Roles,
        AdminTab::Emojis,
        AdminTab::Storage,
        AdminTab::RateLimits,
        AdminTab::Users,
        AdminTab::Invites,
        AdminTab::Updates,
        AdminTab::Metrics,
        AdminTab::Plugins,
        AdminTab::Channels,
    ];

    fn label(self) -> &'static str {
        match self {
            AdminTab::General => "Generelt",
            AdminTab::Roles => "Roller",
            AdminTab::Emojis => "Emojis",
            AdminTab::Storage => "Lager",
            AdminTab::RateLimits => "Rate limits",
            AdminTab::Users => "Brugere",
            AdminTab::Invites => "Invites",
            AdminTab::Updates => "Opdateringer",
            AdminTab::Metrics => "Metrics",
            AdminTab::Plugins => "Plugins",
            AdminTab::Channels => "Kanaler & kategorier",
        }
    }

    fn allowed(self, permissions: &[String]) -> bool {
        let has = |p: &str| has_permission(permissions, p);
        match self {
            AdminTab::General => has("MANAGE_SETTINGS"),
            AdminTab::Roles => has("MANAGE_ROLES"),
            AdminTab::Emojis => has("MANAGE_EMOJIS"),
            AdminTab::Storage => has("MANAGE_STORAGE"),
            AdminTab::RateLimits => has("MANAGE_SETTINGS"),
            AdminTab::Users => has("MANAGE_USERS"),
            AdminTab::Invites => has("MANAGE_INVITES"),
            AdminTab::Updates => has("MANAGE_UPDATES"),
            AdminTab::Metrics => has("VIEW_METRICS"),
            AdminTab::Plugins => has("MANAGE_PLUGINS"),
            AdminTab::Channels => {
                has("MANAGE_CHANNELS")
                    || has("MANAGE_CATEGORIES")
                    || has("MANAGE_CHANNEL_PERMISSIONS")
            }
        }
    }
}

fn has_permission(permissions: &[String], permission: &str) -> bool {
    permissions
        .iter()
        .any(|p| p == "*" || p == permission)
}

fn plugin_color(seed: &str) -> egui::Color32 {
    const COLORS: [egui::Color32; 7] = [
        egui::Color32::from_rgb(235, 69, 158),
        egui::Color32::from_rgb(88, 101, 242),
        egui::Color32::from_rgb(59, 165, 92),
        egui::Color32::from_rgb(250, 168, 26),
        egui::Color32::from_rgb(155, 89, 182),
        egui::Color32::from_rgb(26, 188, 156),
        egui::Color32::from_rgb(52, 152, 219),
    ];
    let lower = seed.to_lowercase();
    if lower.contains("music") {
        return COLORS[0];
    }
    if lower.contains("iptv") || lower.contains("tv") {
        return egui::Color32::from_rgb(52, 152, 219);
    }
    let sum: u32 = seed.bytes().map(|b| b as u32).sum();
    COLORS[(sum as usize) % COLORS.len()]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeleteTarget {
    Category(i64),
    Channel(i64),
}

const ALL_PERMISSIONS: [(&str, &str); 22] = [
    ("SEND_MESSAGES", "Send beskeder"),
    ("REACT_TO_MESSAGES", "Reagér på beskeder"),
    ("PIN_MESSAGES", "Pin beskeder"),
    ("UPLOAD_FILES", "Upload filer"),
    ("SET_PROFILE_IMAGE", "Sæt profilbillede"),
    ("JOIN_VOICE_CHANNELS", "Deltag i stemmekanaler"),
    ("SHARE_SCREEN", "Del skærm"),
    ("ENABLE_WEBCAM", "Aktivér webcam"),
    ("SEND_VOICE_REACTION", "Send stemmereaktion"),
    ("MANAGE_CHANNELS", "Administrer kanaler"),
    ("MANAGE_CHANNEL_PERMISSIONS", "Administrer kanalrettigheder"),
    ("MANAGE_CATEGORIES", "Administrer kategorier"),
    ("MANAGE_ROLES", "Administrer roller"),
    ("MANAGE_EMOJIS", "Administrer emojis"),
    ("MANAGE_SETTINGS", "Administrer serverindstillinger"),
    ("MANAGE_USERS", "Administrer brugere"),
    ("MOVE_MEMBERS", "Flyt medlemmer"),
    ("MANAGE_MESSAGES", "Administrer beskeder"),
    ("MANAGE_STORAGE", "Administrer lager"),
    ("MANAGE_INVITES", "Administrer invites"),
    ("MANAGE_UPDATES", "Administrer opdateringer"),
    ("MANAGE_PLUGINS", "Administrer plugins"),
];

fn permission_hint(perm: &str) -> &'static str {
    match perm {
        "SEND_MESSAGES" => "Lad brugeren skrive beskeder i tekstkanaler.",
        "REACT_TO_MESSAGES" => "Lad brugeren sætte en emoji-reaktion på en besked.",
        "PIN_MESSAGES" => "Lad brugeren fastgøre en besked øverst i en kanal.",
        "UPLOAD_FILES" => "Lad brugeren sende filer og billeder.",
        "SET_PROFILE_IMAGE" => "Lad brugeren vælge et profilbillede.",
        "JOIN_VOICE_CHANNELS" => "Lad brugeren gå ind i stemmekanaler og høre andre.",
        "SHARE_SCREEN" => "Lad brugeren dele sin skærm i en stemmekanal.",
        "ENABLE_WEBCAM" => "Lad brugeren sende video fra sit kamera i en stemmekanal.",
        "SEND_VOICE_REACTION" => "Lad brugeren afspille en lille lyd eller lydeffekt i en stemmekanal.",
        "MANAGE_CHANNELS" => "Lad brugeren oprette, ændre og slette kanaler.",
        "MANAGE_CHANNEL_PERMISSIONS" => "Lad brugeren bestemme, hvem der må se og bruge en kanal.",
        "MANAGE_CATEGORIES" => "Lad brugeren oprette, ændre og slette grupper af kanaler.",
        "MANAGE_ROLES" => "Lad brugeren oprette og ændre roller og hvad de må.",
        "MANAGE_EMOJIS" => "Lad brugeren tilføje og fjerne serverens egne emojis.",
        "MANAGE_SETTINGS" => "Lad brugeren ændre serverens grundindstillinger.",
        "MANAGE_USERS" => "Lad brugeren give roller, banne og fjerne andre brugere.",
        "MOVE_MEMBERS" => "Lad brugeren flytte andre brugere til en anden stemmekanal.",
        "MANAGE_MESSAGES" => "Lad brugeren slette andres beskeder.",
        "MANAGE_STORAGE" => "Lad brugeren ændre hvor meget lagerplads og hvor store filer der må bruges.",
        "MANAGE_INVITES" => "Lad brugeren lave og slette invitationslinks.",
        "MANAGE_UPDATES" => "Lad brugeren tjekke for og starte opdateringer.",
        "MANAGE_PLUGINS" => "Lad brugeren installere, slå til og fjerne tilføjelser (plugins).",
        "MANAGE_PLUGIN_PERMISSIONS" => "Lad brugeren bestemme, hvem der må bruge de forskellige tilføjelser.",
        "USE_PLUGINS" => "Lad brugeren bruge de tilføjelser, der er slået til på serveren.",
        "VIEW_USER_SENSITIVE_DATA" => "Lad brugeren se private oplysninger om andre, fx hvilken enhed de bruger og deres adresse.",
        "VIEW_METRICS" => "Lad brugeren se statistik over serverens forbrug.",
        _ => "Bestemmer, hvad en bruger med rollen må gøre.",
    }
}

// Extra permissions that exist on newer servers; listed so owners can see them too.
const EXTRA_PERMISSIONS: [(&str, &str); 4] = [
    ("MANAGE_PLUGIN_PERMISSIONS", "Administrer plugin-rettigheder"),
    ("USE_PLUGINS", "Brug plugins"),
    ("VIEW_USER_SENSITIVE_DATA", "Vis brugers følsomme data"),
    ("VIEW_METRICS", "Se metrics"),
];

const CHANNEL_PERMISSIONS: [(&str, &str); 6] = [
    ("VIEW_CHANNEL", "Se kanal"),
    ("SEND_MESSAGES", "Send beskeder"),
    ("JOIN", "Deltag"),
    ("SPEAK", "Tal"),
    ("SHARE_SCREEN", "Del skærm"),
    ("WEBCAM", "Webcam"),
];

const STORAGE_FIELDS: [(&str, &str, u8); 19] = [
    ("storageUploadEnabled", "Tillad uploads", 0),
    ("storageFileSharingInDirectMessages", "Del filer i direkte beskeder", 0),
    ("storageQuota", "Samlet plads til filer (bytes)", 1),
    ("storageUploadMaxFileSize", "Maks. filstørrelse ved upload (bytes)", 1),
    ("storageMaxAvatarSize", "Maks. størrelse for profilbillede (bytes)", 1),
    ("storageMaxBannerSize", "Maks. størrelse for banner (bytes)", 1),
    ("storageMaxFilesPerMessage", "Maks. filer pr. besked", 1),
    ("storageSpaceQuotaByUser", "Plads pr. bruger (bytes, 0 = ingen grænse)", 1),
    ("storageOverflowAction", "Når lageret er fuldt", 2),
    ("storageSignedUrlsEnabled", "Brug midlertidige links til filer", 0),
    ("storageSignedUrlsTtlSeconds", "Hvor længe et midlertidigt link virker (sekunder)", 1),
    ("storageSignedUrlsIncludeAssets", "Brug også midlertidige links til billeder", 0),
    ("storageImageOptimizationEnabled", "Gør uploadede billeder mindre", 0),
    ("storageImageOptimizationQuality", "Billedkvalitet (1-100)", 1),
    ("storageMediaProxyEnabled", "Hent billeder og videoer for brugerne", 0),
    ("storageMediaProxyMaxSize", "Maks. filstørrelse ved hentning (bytes)", 1),
    ("storageMediaProxyTimeoutSeconds", "Ventetid på svar (sekunder)", 1),
    ("storageMediaProxyCacheSeconds", "Gem hentede filer i (sekunder)", 1),
    ("storageMediaProxyMaxRedirects", "Maks. videresendelser af links", 1),
];

const RATE_LIMITERS: [(&str, &str); 12] = [
    ("login", "Log ind"),
    ("joinServer", "Deltag på server"),
    ("useSecretToken", "Brug hemmeligt login-link"),
    ("password", "Adgangskode"),
    ("sendMessage", "Send besked"),
    ("search", "Søgning"),
    ("signalTyping", "Skriver-indikator"),
    ("joinVoiceChannel", "Deltag i stemmekanal"),
    ("voiceReaction", "Stemmereaktion"),
    ("voiceState", "Stemmetilstand"),
    ("voiceStream", "Stemmestreams"),
    ("mediaProxy", "Hentning fra andre sider"),
];

const METRIC_RANGES: [&str; 7] = ["5m", "15m", "1h", "6h", "24h", "7d", "30d"];

pub struct AdminPanel {
    pub open: bool,
    tab: AdminTab,
    error: Option<String>,
    message: Option<String>,
    data: HashMap<String, Value>,
    loading: HashSet<String>,
    // Plugins: installed/marketplace sub-tab and registry data
    plugins_subtab: usize,
    marketplace_entries: Option<Vec<Value>>,
    marketplace_loading: bool,
    marketplace_error: Option<String>,
    marketplace_search: String,
    plugin_search: String,
    plugin_upload_path: String,
    // General
    settings_loaded: bool,
    name: String,
    description: String,
    password: String,
    only_ask_password_first_join: bool,
    allow_new_users: bool,
    direct_messages: bool,
    enable_plugins: bool,
    simulcast: bool,
    enable_search: bool,
    link_previews: bool,
    welcome_dialog: bool,
    metrics: bool,
    server_id: String,
    logo_name: String,
    logo_path: String,
    // Roles
    selected_role: Option<i64>,
    role_loaded_id: Option<i64>,
    role_name: String,
    role_color: String,
    role_permissions: HashSet<String>,
    role_quota_override: bool,
    role_quota_gb: f64,
    confirm_delete_role: bool,
    // Emojis
    emoji_names: HashMap<i64, String>,
    emoji_search: String,
    selected_emoji: Option<i64>,
    new_emoji_name: String,
    new_emoji_path: String,
    confirm_delete_emoji: Option<i64>,
    // Storage
    storage_form: Map<String, Value>,
    storage_nums: HashMap<String, String>,
    // Rate limits
    rl_form: Option<Value>,
    rl_nums: HashMap<String, String>,
    rl_enabled_in_config: bool,
    // Users
    selected_user: Option<i64>,
    user_reason: String,
    user_wipe: bool,
    confirm_delete_user: bool,
    user_sessions: Option<Vec<Value>>,
    sessions_for: Option<i64>,
    sessions_loading: bool,
    // Invites
    invite_max_uses: String,
    invite_days: String,
    invite_code: String,
    invite_role: Option<i64>,
    confirm_delete_invite: Option<i64>,
    // Metrics
    metrics_range: String,
    // Plugins
    plugin_install_id: String,
    plugin_install_version: String,
    confirm_remove_plugin: Option<String>,
    // Plugin view entries in the sidebar (one link per enabled plugin)
    plugin_view: Option<String>,
    plugin_view_tab: usize,
    plugin_settings_form: HashMap<String, Value>,
    plugin_settings_saved: HashMap<String, Value>,
    plugin_selected_command: Option<String>,
    plugin_command_args: HashMap<String, String>,
    plugin_command_result: Option<Result<Value, String>>,
    plugin_caps_form: HashMap<String, Value>,
    plugin_caps_saved: HashMap<String, Value>,
    plugin_cap_roles: Vec<Value>,
    plugin_cap_audience: Option<i64>,
    // Updates
    confirm_update: bool,
    // Channels
    new_category: String,
    new_channel_name: String,
    new_channel_kind: String,
    new_channel_category: Option<i64>,
    category_names: HashMap<i64, String>,
    channel_names: HashMap<i64, String>,
    channel_topics: HashMap<i64, String>,
    channel_private: HashMap<i64, bool>,
    confirm_delete: Option<DeleteTarget>,
    // Channel permissions
    perm_channel: Option<i64>,
    perm_role_id: Option<i64>,
    perm_user_id: Option<i64>,
    perm_is_user: bool,
    perm_selected: HashSet<String>,
    confirm_delete_perm: Option<(bool, i64)>,
}

impl AdminPanel {
    pub fn new() -> Self {
        AdminPanel {
            open: false,
            tab: AdminTab::General,
            error: None,
            message: None,
            data: HashMap::new(),
            loading: HashSet::new(),
            plugins_subtab: 0,
            marketplace_entries: None,
            marketplace_loading: false,
            marketplace_error: None,
            marketplace_search: String::new(),
            plugin_search: String::new(),
            plugin_upload_path: String::new(),
            settings_loaded: false,
            name: String::new(),
            description: String::new(),
            password: String::new(),
            only_ask_password_first_join: false,
            allow_new_users: false,
            direct_messages: true,
            enable_plugins: false,
            simulcast: false,
            enable_search: true,
            link_previews: true,
            welcome_dialog: true,
            metrics: true,
            server_id: String::new(),
            logo_name: String::new(),
            logo_path: String::new(),
            selected_role: None,
            role_loaded_id: None,
            role_name: String::new(),
            role_color: "#ffffff".to_string(),
            role_permissions: HashSet::new(),
            role_quota_override: false,
            role_quota_gb: 0.0,
            confirm_delete_role: false,
            emoji_names: HashMap::new(),
            emoji_search: String::new(),
            selected_emoji: None,
            new_emoji_name: String::new(),
            new_emoji_path: String::new(),
            confirm_delete_emoji: None,
            storage_form: Map::new(),
            storage_nums: HashMap::new(),
            rl_form: None,
            rl_nums: HashMap::new(),
            rl_enabled_in_config: false,
            selected_user: None,
            user_reason: String::new(),
            user_wipe: false,
            confirm_delete_user: false,
            user_sessions: None,
            sessions_for: None,
            sessions_loading: false,
            invite_max_uses: String::new(),
            invite_days: String::new(),
            invite_code: String::new(),
            invite_role: None,
            confirm_delete_invite: None,
            metrics_range: "5m".to_string(),
            plugin_install_id: String::new(),
            plugin_install_version: String::new(),
            confirm_remove_plugin: None,
            plugin_view: None,
            plugin_view_tab: 0,
            plugin_settings_form: HashMap::new(),
            plugin_settings_saved: HashMap::new(),
            plugin_selected_command: None,
            plugin_command_args: HashMap::new(),
            plugin_command_result: None,
            plugin_caps_form: HashMap::new(),
            plugin_caps_saved: HashMap::new(),
            plugin_cap_roles: Vec::new(),
            plugin_cap_audience: None,
            confirm_update: false,
            new_category: String::new(),
            new_channel_name: String::new(),
            new_channel_kind: "TEXT".to_string(),
            new_channel_category: None,
            category_names: HashMap::new(),
            channel_names: HashMap::new(),
            channel_topics: HashMap::new(),
            channel_private: HashMap::new(),
            confirm_delete: None,
            perm_channel: None,
            perm_role_id: None,
            perm_user_id: None,
            perm_is_user: false,
            perm_selected: HashSet::new(),
            confirm_delete_perm: None,
        }
    }

    /// Open the panel; data for the current tab is requested by the next `ui` call.
    pub fn open_and_load(&mut self, _cmd_tx: &UnboundedSender<UiCommand>) {
        self.open = true;
        self.tab = AdminTab::General;
        self.error = None;
        self.message = None;
        self.confirm_delete = None;
        self.confirm_delete_role = false;
        self.confirm_delete_user = false;
        self.confirm_delete_emoji = None;
        self.confirm_delete_invite = None;
        self.confirm_remove_plugin = None;
        self.plugin_view = None;
        self.plugin_view_tab = 0;
        self.plugin_settings_form.clear();
        self.plugin_settings_saved.clear();
        self.plugin_selected_command = None;
        self.plugin_command_args.clear();
        self.plugin_command_result = None;
        self.plugin_caps_form.clear();
        self.plugin_caps_saved.clear();
        self.plugin_cap_roles.clear();
        self.plugin_cap_audience = None;
        self.confirm_update = false;
        self.role_loaded_id = None;
        self.storage_form.clear();
        self.storage_nums.clear();
        self.rl_form = None;
        self.rl_nums.clear();
        self.emoji_names.clear();
        self.user_sessions = None;
        self.sessions_for = None;
        self.perm_channel = None;
        self.category_names.clear();
        self.channel_names.clear();
        self.channel_topics.clear();
        self.channel_private.clear();
        self.loading.clear();
        // Keep data so tabs reopen fast, but always refresh after a new open.
        self.data.clear();
    }

    pub fn reset(&mut self) {
        *self = AdminPanel::new();
    }


    pub fn close(&mut self) {
        self.open = false;
    }

    /// Open the panel directly on the users tab with one user selected.
    pub fn open_user(&mut self, user_id: i64) {
        self.open = true;
        self.tab = AdminTab::Users;
        self.error = None;
        self.message = None;
        self.selected_user = Some(user_id);
        self.user_sessions = None;
        self.sessions_for = None;
        self.sessions_loading = false;
        self.user_reason.clear();
        self.user_wipe = false;
        self.confirm_delete_user = false;
        self.confirm_delete = None;
        self.confirm_delete_role = false;
        self.confirm_delete_emoji = None;
        self.confirm_delete_invite = None;
        self.confirm_remove_plugin = None;
        self.plugin_view = None;
        self.plugin_view_tab = 0;
        self.plugin_settings_form.clear();
        self.plugin_settings_saved.clear();
        self.plugin_selected_command = None;
        self.plugin_command_args.clear();
        self.plugin_command_result = None;
        self.plugin_caps_form.clear();
        self.plugin_caps_saved.clear();
        self.plugin_cap_roles.clear();
        self.plugin_cap_audience = None;
        self.confirm_update = false;
        self.role_loaded_id = None;
        self.storage_form.clear();
        self.storage_nums.clear();
        self.rl_form = None;
        self.rl_nums.clear();
        self.emoji_names.clear();
        self.perm_channel = None;
        self.category_names.clear();
        self.channel_names.clear();
        self.channel_topics.clear();
        self.channel_private.clear();
        self.loading.clear();
        self.data.clear();
    }

    /// Open the panel directly on the channels & categories tab.
    pub fn open_channels(&mut self) {
        self.open = true;
        self.tab = AdminTab::Channels;
        self.error = None;
        self.message = None;
        self.confirm_delete = None;
    }

    // Legacy entry points kept for the old UiEvent variants.
    pub fn on_settings(&mut self, value: &Value) {
        self.on_rpc_data("admin.settings", value.clone());
    }

    pub fn on_done(&mut self, message: String) {
        self.error = None;
        self.message = Some(message);
    }

    pub fn on_error(&mut self, message: String) {
        self.message = None;
        self.error = Some(message);
    }

    fn query(
        &mut self,
        cmd_tx: &UnboundedSender<UiCommand>,
        key: &str,
        path: &str,
        input: Option<Value>,
    ) {
        if self.loading.contains(key) {
            return;
        }
        self.loading.insert(key.to_string());
        let _ = cmd_tx.send(UiCommand::RpcQuery {
            key: key.to_string(),
            path: path.to_string(),
            input,
        });
    }

    fn mutate(
        &mut self,
        cmd_tx: &UnboundedSender<UiCommand>,
        key: &str,
        path: &str,
        input: Option<Value>,
        ok: &str,
    ) {
        self.error = None;
        self.message = Some("Gemmer...".to_string());
        let _ = cmd_tx.send(UiCommand::RpcMutate {
            key: key.to_string(),
            path: path.to_string(),
            input,
            ok: ok.to_string(),
        });
    }

    fn ensure_loaded(&mut self, cmd_tx: &UnboundedSender<UiCommand>) {
        let tab = self.tab;
        match tab {
            AdminTab::General => {
                if !self.data.contains_key("admin.settings") {
                    self.query(cmd_tx, "admin.settings", "others.getSettings", None);
                }
            }
            AdminTab::Roles => {
                if !self.data.contains_key("admin.roles") {
                    self.query(cmd_tx, "admin.roles", "roles.getAll", None);
                }
            }
            AdminTab::Emojis => {
                if !self.data.contains_key("admin.emojis") {
                    self.query(cmd_tx, "admin.emojis", "emojis.getAll", None);
                }
            }
            AdminTab::Storage => {
                if !self.data.contains_key("admin.storage") {
                    self.query(cmd_tx, "admin.storage", "others.getStorageSettings", None);
                }
            }
            AdminTab::RateLimits => {
                if !self.data.contains_key("admin.ratelimits") {
                    self.query(cmd_tx, "admin.ratelimits", "others.getRateLimits", None);
                }
            }
            AdminTab::Users => {
                if !self.data.contains_key("admin.users") {
                    self.query(cmd_tx, "admin.users", "users.getAll", None);
                }
            }
            AdminTab::Invites => {
                if !self.data.contains_key("admin.invites") {
                    self.query(cmd_tx, "admin.invites", "invites.getAll", None);
                }
            }
            AdminTab::Updates => {
                if !self.data.contains_key("admin.update") {
                    self.query(cmd_tx, "admin.update", "others.getUpdate", None);
                }
            }
            AdminTab::Metrics => {
                if !self.data.contains_key("admin.metrics") {
                    let range = self.metrics_range.clone();
                    self.query(
                        cmd_tx,
                        "admin.metrics",
                        "others.getMetrics",
                        Some(json!({ "range": range })),
                    );
                }
            }
            AdminTab::Plugins => {
                if !self.data.contains_key("admin.plugins") {
                    self.query(cmd_tx, "admin.plugins", "plugins.get", None);
                }
            }
            AdminTab::Channels => {}
        }
    }

    pub fn on_marketplace_data(&mut self, bytes: &[u8]) {
        self.marketplace_loading = false;
        self.marketplace_error = None;
        match serde_json::from_slice::<Value>(bytes) {
            Ok(Value::Array(rows)) => {
                let mut entries: Vec<Value> = rows
                    .into_iter()
                    .filter(|row| {
                        row.get("plugin").and_then(|p| p.get("id")).and_then(Value::as_str).is_some()
                            && row.get("versions").and_then(Value::as_array).is_some()
                    })
                    .collect();
                entries.sort_by(|a, b| {
                    let ta = latest_version_timestamp(a);
                    let tb = latest_version_timestamp(b);
                    tb.cmp(&ta)
                });
                self.marketplace_entries = Some(entries);
            }
            _ => {
                self.marketplace_error = Some("Kunne ikke læse plugin-registeret.".to_string());
            }
        }
    }

    pub fn on_marketplace_error(&mut self, error: String) {
        self.marketplace_loading = false;
        self.marketplace_error = Some(error);
    }

    pub fn on_rpc_data(&mut self, key: &str, value: Value) {
        self.loading.remove(key);
        if key.starts_with("plugin.settings:") {
            self.plugin_settings_form.clear();
            self.plugin_settings_saved.clear();
            if let Some(values) = value.get("values").and_then(Value::as_object) {
                for (k, v) in values {
                    self.plugin_settings_form.insert(k.clone(), v.clone());
                    self.plugin_settings_saved.insert(k.clone(), v.clone());
                }
            }
            self.data.insert(key.to_string(), value);
            return;
        }
        if key.starts_with("plugin.commands:") {
            let id = key.trim_start_matches("plugin.commands:").to_string();
            let list = value.get(&id).and_then(Value::as_array).cloned().unwrap_or_default();
            let names: Vec<String> = list
                .iter()
                .filter_map(|c| c.get("name").and_then(Value::as_str).map(String::from))
                .collect();
            if self
                .plugin_selected_command
                .as_ref()
                .map(|c| !names.contains(c))
                .unwrap_or(true)
            {
                self.plugin_selected_command = names.first().cloned();
                self.plugin_command_args.clear();
                self.plugin_command_result = None;
            }
            self.data.insert(key.to_string(), value);
            return;
        }
        if key.starts_with("plugin.logs:") {
            self.data.insert(key.to_string(), value);
            return;
        }
        if key == "plugin.roles" {
            self.plugin_cap_roles = value.as_array().cloned().unwrap_or_default();
            self.data.insert(key.to_string(), value);
            return;
        }
        if key.starts_with("plugin.caps:") {
            self.plugin_caps_form.clear();
            self.plugin_caps_saved.clear();
            if let Some(caps) = value.get("capabilities").and_then(Value::as_array) {
                for cap in caps {
                    let ctype = cap.get("type").and_then(Value::as_str).unwrap_or("");
                    let cname = cap.get("name").and_then(Value::as_str).unwrap_or("");
                    let ckey = format!("{ctype}:{cname}");
                    let configured = cap.get("configured").and_then(Value::as_bool).unwrap_or(false);
                    let source = if configured {
                        cap
                    } else {
                        cap.get("defaultAccess").unwrap_or(cap)
                    };
                    let mode = source.get("mode").and_then(Value::as_str).unwrap_or("public");
                    let roles = source
                        .get("roleIds")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let entry = json!({
                        "configured": configured,
                        "mode": mode,
                        "roleIds": roles
                    });
                    self.plugin_caps_form.insert(ckey.clone(), entry.clone());
                    self.plugin_caps_saved.insert(ckey, entry);
                }
            }
            self.data.insert(key.to_string(), value);
            return;
        }
        match key {
            "admin.settings" => self.apply_general(value.clone()),
            "admin.emojis" => {
                self.emoji_names.clear();
                for e in value.as_array().into_iter().flatten() {
                    if let Some(id) = e.get("id").and_then(Value::as_i64) {
                        let name = e.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                        self.emoji_names.insert(id, name);
                    }
                }
                self.data.insert(key.to_string(), value);
            }
            "admin.roles" => {
                self.role_loaded_id = None;
                self.data.insert(key.to_string(), value);
            }
            "admin.storage" => {
                self.storage_form.clear();
                self.storage_nums.clear();
                if let Some(ss) = value.get("storageSettings").and_then(Value::as_object) {
                    for (field, _, kind) in STORAGE_FIELDS {
                        let v = ss.get(field).cloned().unwrap_or(Value::Null);
                        if kind == 1 {
                            let s = value_to_display_number(&v);
                            self.storage_nums.insert(field.to_string(), s);
                        }
                        self.storage_form.insert(field.to_string(), v);
                    }
                }
                self.data.insert(key.to_string(), value);
            }
            "admin.ratelimits" => {
                let rl = value.get("rateLimits").cloned().unwrap_or_else(|| json!({}));
                self.rl_enabled_in_config = value
                    .get("enabledInConfig")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.rl_nums.clear();
                for (key, path) in self.rl_all_paths() {
                    let v = get_path(&rl, &path);
                    self.rl_nums.insert(key, value_to_display_number(&v));
                }
                self.rl_form = Some(rl);
                self.data.insert(key.to_string(), value);
            }
            "admin.users" => {
                self.data.insert(key.to_string(), value);
            }
            "admin.usersessions" => {
                self.sessions_loading = false;
                self.user_sessions = value.as_array().cloned();
                self.data.insert(key.to_string(), value);
            }
            "admin.channelperms" => {
                self.data.insert(key.to_string(), value);
            }
            _ => {
                self.data.insert(key.to_string(), value);
            }
        }
    }

    fn apply_general(&mut self, value: Value) {
        let flag = |key: &str, default: bool| {
            value.get(key).and_then(Value::as_bool).unwrap_or(default)
        };
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        self.name = text("name");
        self.description = text("description");
        self.password = text("password");
        self.only_ask_password_first_join = flag("onlyAskForPasswordOnFirstJoin", false);
        self.allow_new_users = flag("allowNewUsers", false);
        self.direct_messages = flag("directMessagesEnabled", true);
        self.enable_plugins = flag("enablePlugins", false);
        self.simulcast = flag("webRtcSimulcastEnabled", false);
        self.enable_search = flag("enableSearch", true);
        self.link_previews = flag("enableLinkPreviews", true);
        self.welcome_dialog = flag("showWelcomeDialog", true);
        self.metrics = flag("metricsEnabled", true);
        self.server_id = text("serverId");
        self.logo_name = value
            .get("logo")
            .filter(|l| !l.is_null())
            .and_then(|l| l.get("originalName").or_else(|| l.get("name")))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.settings_loaded = true;
        self.data.insert("admin.settings".to_string(), value);
    }

    pub fn on_rpc_done(
        &mut self,
        key: &str,
        message: String,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        if !key.starts_with("admin.") && !key.starts_with("plugin.") {
            return;
        }
        if let Some(id) = key.strip_prefix("plugin.settings.edit:") {
            self.error = None;
            self.message = Some(message);
            let k = format!("plugin.settings:{id}");
            self.data.remove(&k);
            self.loading.remove(&k);
            if self.plugin_view.as_deref() == Some(id) {
                self.ensure_plugin_tab(cmd_tx);
            }
            return;
        }
        if let Some(id) = key.strip_prefix("plugin.caps.edit:") {
            self.error = None;
            self.message = Some(message);
            let k = format!("plugin.caps:{id}");
            self.data.remove(&k);
            self.loading.remove(&k);
            if self.plugin_view.as_deref() == Some(id) {
                self.ensure_plugin_tab(cmd_tx);
            }
            return;
        }
        if key == "admin.logo" {
            self.loading.remove("admin.settings");
            self.data.remove("admin.settings");
        }
        self.error = None;
        self.message = Some(message);
        match key {
            "admin.general" | "admin.logo" => {
                self.data.remove("admin.settings");
                self.settings_loaded = false;
            }
            "admin.roles.edit" => {
                self.data.remove("admin.roles");
                self.role_loaded_id = None;
            }
            "admin.emojis.edit" | "admin.emojis.add" => {
                self.data.remove("admin.emojis");
                self.emoji_names.clear();
            }
            "admin.storage.edit" => {
                self.data.remove("admin.storage");
            }
            "admin.ratelimits.edit" => {
                self.data.remove("admin.ratelimits");
            }
            "admin.users.edit" => {
                self.data.remove("admin.users");
            }
            "admin.usersessions.edit" => {
                self.user_sessions = None;
                self.sessions_loading = false;
            }
            "admin.invites.edit" => {
                self.data.remove("admin.invites");
            }
            "admin.update.edit" => {
                self.data.remove("admin.update");
            }
            "admin.plugins.edit" | "admin.plugins.upload" => {
                self.data.remove("admin.plugins");
            }
            "admin.channels.edit" => {
                self.category_names.clear();
                self.channel_names.clear();
                self.channel_topics.clear();
                self.channel_private.clear();
                self.confirm_delete = None;
                self.data.remove("admin.channelperms");
            }
            "admin.perms.edit" => {
                self.data.remove("admin.channelperms");
                self.confirm_delete_perm = None;
            }
            _ => {}
        }
        if key == "admin.emojis.add" {
            self.new_emoji_name.clear();
            self.new_emoji_path.clear();
        }
        // Immediately reload the affected tab data.
        match key {
            "admin.general" | "admin.logo" => {
                self.query(cmd_tx, "admin.settings", "others.getSettings", None);
            }
            "admin.roles.edit" => {
                self.query(cmd_tx, "admin.roles", "roles.getAll", None);
            }
            "admin.emojis.edit" | "admin.emojis.add" => {
                self.query(cmd_tx, "admin.emojis", "emojis.getAll", None);
            }
            "admin.storage.edit" => {
                self.query(cmd_tx, "admin.storage", "others.getStorageSettings", None);
            }
            "admin.ratelimits.edit" => {
                self.query(cmd_tx, "admin.ratelimits", "others.getRateLimits", None);
            }
            "admin.users.edit" => {
                self.query(cmd_tx, "admin.users", "users.getAll", None);
            }
            "admin.usersessions.edit" => {
                if let Some(user_id) = self.selected_user {
                    self.sessions_loading = true;
                    self.query(
                        cmd_tx,
                        "admin.usersessions",
                        "users.getSessions",
                        Some(json!({ "userId": user_id })),
                    );
                }
            }
            "admin.invites.edit" => {
                self.query(cmd_tx, "admin.invites", "invites.getAll", None);
            }
            "admin.update.edit" => {
                self.query(cmd_tx, "admin.update", "others.getUpdate", None);
            }
            "admin.plugins.edit" => {
                self.query(cmd_tx, "admin.plugins", "plugins.get", None);
            }
            "admin.perms.edit" => {
                if let Some(channel_id) = self.perm_channel {
                    self.query(
                        cmd_tx,
                        "admin.channelperms",
                        "channels.getPermissions",
                        Some(json!({ "channelId": channel_id })),
                    );
                }
            }
            _ => {}
        }
    }

    pub fn on_rpc_error(&mut self, key: &str, error: String) {
        if !key.starts_with("admin.") && !key.starts_with("plugin.") {
            return;
        }
        self.loading.remove(key);
        if key == "admin.usersessions" || key == "admin.usersessions.edit" {
            self.sessions_loading = false;
        }
        self.message = None;
        self.error = Some(error);
    }

    fn open_plugin_view(&mut self, cmd_tx: &UnboundedSender<UiCommand>, id: String) {
        for key in [
            format!("plugin.settings:{id}"),
            format!("plugin.commands:{id}"),
            format!("plugin.logs:{id}"),
            format!("plugin.caps:{id}"),
        ] {
            self.data.remove(&key);
            self.loading.remove(&key);
        }
        self.plugin_view = Some(id.clone());
        self.plugin_view_tab = 0;
        self.plugin_settings_form.clear();
        self.plugin_settings_saved.clear();
        self.plugin_selected_command = None;
        self.plugin_command_args.clear();
        self.plugin_command_result = None;
        self.plugin_caps_form.clear();
        self.plugin_caps_saved.clear();
        self.plugin_cap_audience = None;
        self.error = None;
        self.message = None;
        self.ensure_plugin_tab(cmd_tx);
    }

    fn ensure_plugin_tab(&mut self, cmd_tx: &UnboundedSender<UiCommand>) {
        let Some(id) = self.plugin_view.clone() else {
            return;
        };
        let input = Some(json!({ "pluginId": id }));
        match self.plugin_view_tab {
            0 => {
                let key = format!("plugin.settings:{id}");
                if !self.data.contains_key(&key) {
                    self.query(cmd_tx, &key, "plugins.getSettings", input);
                }
            }
            1 => {
                let key = format!("plugin.commands:{id}");
                if !self.data.contains_key(&key) {
                    self.query(cmd_tx, &key, "plugins.getCommands", input);
                }
            }
            2 => {
                let key = format!("plugin.logs:{id}");
                if !self.data.contains_key(&key) {
                    self.query(cmd_tx, &key, "plugins.getLogs", input);
                }
            }
            _ => {
                let key = format!("plugin.caps:{id}");
                if !self.data.contains_key(&key) {
                    self.query(cmd_tx, &key, "plugins.getCapabilities", input);
                }
            }
        }
        if (self.plugin_view_tab == 0 || self.plugin_view_tab == 3)
            && self.plugin_cap_roles.is_empty()
            && !self.loading.contains("plugin.roles")
        {
            self.query(cmd_tx, "plugin.roles", "roles.getAll", None);
        }
    }

    pub fn on_plugin_command_result(&mut self, plugin_id: &str, result: Result<Value, String>) {
        if self.plugin_view.as_deref() == Some(plugin_id) {
            match &result {
                Ok(_) => {
                    self.error = None;
                    self.message = Some("Kommandoen er kørt.".to_string());
                }
                Err(e) => {
                    self.message = None;
                    self.error = Some(format!("Kommandoen fejlede: {e}"));
                }
            }
            self.plugin_command_result = Some(result);
        }
    }

    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        state: &ClientState,
        permissions: &[String],
        base_url: &str,
        cmd_tx: &UnboundedSender<UiCommand>,
        images: &mut ImageCache,
    ) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        // Make sure the active tab is still allowed; otherwise pick the first allowed one.
        if !self.tab.allowed(permissions) {
            self.tab = AdminTab::ALL
                .into_iter()
                .find(|t| t.allowed(permissions))
                .unwrap_or(AdminTab::Channels);
        }
        self.ensure_loaded(cmd_tx);
        if has_permission(permissions, "MANAGE_PLUGINS") {
            if !self.data.contains_key("admin.plugins") && !self.loading.contains("admin.plugins") {
                self.query(cmd_tx, "admin.plugins", "plugins.get", None);
            }
            if !self.data.contains_key("admin.settings") && !self.loading.contains("admin.settings")
            {
                self.query(cmd_tx, "admin.settings", "others.getSettings", None);
            }
        }
        let plugins_enabled = self
            .data
            .get("admin.settings")
            .and_then(|v| v.get("enablePlugins"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !plugins_enabled {
            self.plugin_view = None;
        }
        if let Some(pid) = self.plugin_view.clone() {
            if let Some(arr) = self
                .data
                .get("admin.plugins")
                .and_then(|d| d.get("plugins"))
                .and_then(Value::as_array)
            {
                let still_enabled = arr.iter().any(|p| {
                    p.get("id").and_then(Value::as_str) == Some(pid.as_str())
                        && p.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                });
                if !still_enabled {
                    self.plugin_view = None;
                }
            }
        }
        if self.plugin_view.is_some() {
            self.ensure_plugin_tab(cmd_tx);
        }

        let screen = ctx.screen_rect();
        let max_outer_w = (screen.width() - 24.0).max(620.0);
        let max_outer_h = (screen.height() - 24.0).max(440.0);
        let win_w = 960.0_f32.min(max_outer_w - 56.0).max(580.0);
        let win_h = 660.0_f32.min(max_outer_h - 84.0).max(380.0);
        egui::Window::new("Serverindstillinger")
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .default_width(win_w)
            .default_height(win_h)
            .min_width(win_w.min(740.0))
            .min_height(win_h.min(480.0))
            .max_width((max_outer_w - 56.0).max(580.0))
            .max_height((max_outer_h - 84.0).max(380.0))
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(screen.center())
            .frame(
                egui::Frame::none()
                    .fill(BG)
                    .stroke(egui::Stroke::new(1.0, BORDER))
                    .rounding(8.0)
                    .inner_margin(egui::Margin::symmetric(14, 12)),
            )
            .show(ctx, |ui| {
                ui.set_min_width((win_w - 36.0).max(380.0));
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Serverindstillinger")
                            .color(TEXT)
                            .strong()
                            .size(15.0),
                    );
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if crate::app::close_x_button(ui) {
                                open = false;
                            }
                        },
                    );
                });
                ui.separator();
                if let Some(err) = self.error.clone() {
                    egui::Frame::none()
                        .fill(RED_BG)
                        .rounding(5.0)
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            ui.colored_label(egui::Color32::from_rgb(248, 160, 160), err);
                        });
                }
                if let Some(msg) = self.message.clone() {
                    ui.colored_label(GREEN, msg);
                }
                ui.add_space(4.0);
                let banner_h = if self.error.is_some() { 34.0 } else { 0.0 }
                    + if self.message.is_some() { 22.0 } else { 0.0 };
                let body_h = (win_h - 140.0 - banner_h).max(180.0);
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(168.0, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(168.0);
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .max_height(body_h)
                                .show(ui, |ui| {
                                    ui.set_width(164.0);
                                    let old_tab = self.tab;
                                    for tab in AdminTab::ALL {
                                        if tab == AdminTab::Channels || !tab.allowed(permissions) {
                                            continue;
                                        }
                                        let selected = self.tab == tab && self.plugin_view.is_none();
                                        let icon = match tab {
                                            AdminTab::General => LineIcon::Gear,
                                            AdminTab::Roles => LineIcon::Shield,
                                            AdminTab::Emojis => LineIcon::Smiley,
                                            AdminTab::Storage => LineIcon::Package,
                                            AdminTab::RateLimits => LineIcon::Gauge,
                                            AdminTab::Users => LineIcon::Users,
                                            AdminTab::Invites => LineIcon::Mail,
                                            AdminTab::Updates => LineIcon::Refresh,
                                            AdminTab::Metrics => LineIcon::Activity,
                                            AdminTab::Plugins => LineIcon::Grid,
                                            AdminTab::Channels => LineIcon::Grid,
                                        };
                                        if nav_row(ui, NavIcon::Line(icon), tab.label(), selected) {
                                            self.tab = tab;
                                            self.plugin_view = None;
                                            self.error = None;
                                            self.message = None;
                                            self.confirm_delete = None;
                                            self.confirm_delete_role = false;
                                            self.confirm_delete_user = false;
                                            self.perm_channel = None;
                                        }
                                    }
                                    if self.tab != old_tab {
                                        self.ensure_loaded(cmd_tx);
                                    }
                                    if has_permission(permissions, "MANAGE_PLUGINS") && plugins_enabled {
                                        let plist: Vec<(String, String, bool, Option<String>)> = self
                                            .data
                                            .get("admin.plugins")
                                            .and_then(|d| d.get("plugins"))
                                            .and_then(Value::as_array)
                                            .map(|arr| {
                                                arr.iter()
                                                    .filter(|p| {
                                                        p.get("enabled")
                                                            .and_then(Value::as_bool)
                                                            .unwrap_or(false)
                                                    })
                                                    .filter_map(|p| {
                                                        let id = p
                                                            .get("id")
                                                            .and_then(Value::as_str)?
                                                            .to_string();
                                                        let name = p
                                                            .get("name")
                                                            .and_then(Value::as_str)
                                                            .unwrap_or(&id)
                                                            .to_string();
                                                        let has_err = p
                                                            .get("loadError")
                                                            .and_then(Value::as_str)
                                                            .map(|e| !e.is_empty())
                                                            .unwrap_or(false);
                                                        let logo = p
                                                            .get("logo")
                                                            .and_then(Value::as_str)
                                                            .filter(|u| !u.is_empty())
                                                            .map(|u| {
                                                                if u.starts_with("http")
                                                                    || u.starts_with("data:")
                                                                {
                                                                    u.to_string()
                                                                } else {
                                                                    format!(
                                                                        "{}/{}",
                                                                        base_url.trim_end_matches('/'),
                                                                        u.trim_start_matches('/')
                                                                    )
                                                                }
                                                            });
                                                        Some((id, name, has_err, logo))
                                                    })
                                                    .collect()
                                            })
                                            .unwrap_or_default();
                                        if !plist.is_empty() {
                                            ui.add_space(4.0);
                                            ui.separator();
                                            ui.add_space(4.0);
                                            for (pid, name, has_err, logo) in plist {
                                                let selected = self.plugin_view.as_deref()
                                                    == Some(pid.as_str());
                                                let short: String = if name.chars().count() > 18 {
                                                    format!(
                                                        "{}…",
                                                        name.chars().take(17).collect::<String>()
                                                    )
                                                } else {
                                                    name.clone()
                                                };
                                                let label = if has_err {
                                                    format!("⚠  {short}")
                                                } else {
                                                    short.clone()
                                                };
                                                let tex = logo
                                                    .as_deref()
                                                    .and_then(|url| images.texture(ui.ctx(), cmd_tx, url));
                                                let color = plugin_color(&name);
                                                let initial = name
                                                    .chars()
                                                    .next()
                                                    .map(|c| c.to_uppercase().to_string())
                                                    .unwrap_or_else(|| "?".to_string());
                                                let icon = NavIcon::Plugin {
                                                    texture: tex,
                                                    color,
                                                    initial,
                                                };
                                                if nav_row(ui, icon, &label, selected) {
                                                    self.open_plugin_view(cmd_tx, pid);
                                                }
                                            }
                                        }
                                    }
                                });
                        },
                    );
                    ui.separator();
                    let right_w = ui.available_width().max(300.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(right_w, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(right_w);
                            ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                                )
                                .max_height(body_h)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    if let Some(pid) = self.plugin_view.clone() {
                                        self.ui_plugin_view(
                                            ui, &pid, state, permissions, cmd_tx, images,
                                        );
                                    } else {
                                    match self.tab {
                                        AdminTab::General => {
                                            self.ui_general(ui, cmd_tx, base_url, images)
                                        }
                                        AdminTab::Roles => self.ui_roles(ui, cmd_tx),
                                        AdminTab::Emojis => {
                                            self.ui_emojis(ui, cmd_tx, base_url, images)
                                        }
                                        AdminTab::Storage => self.ui_storage(ui, cmd_tx),
                                        AdminTab::RateLimits => self.ui_rate_limits(ui, cmd_tx),
                                        AdminTab::Users => {
                                            self.ui_users(ui, state, base_url, cmd_tx, images)
                                        }
                                        AdminTab::Invites => {
                                            self.ui_invites(ui, state, base_url, cmd_tx)
                                        }
                                        AdminTab::Updates => self.ui_updates(ui, cmd_tx),
                                        AdminTab::Metrics => self.ui_metrics(ui, cmd_tx),
                                        AdminTab::Plugins => {
                                            self.ui_plugins(ui, cmd_tx, base_url, images)
                                        }
                                        AdminTab::Channels => {
                                            self.ui_channels(ui, state, permissions, cmd_tx)
                                        }
                                    }
                                    }
                                });
                        },
                    );
                });
            });
        self.open = open;
    }

    // ------------------------------------------------------------------ Plugin view
    fn ui_plugin_view(
        &mut self,
        ui: &mut egui::Ui,
        plugin_id: &str,
        state: &ClientState,
        permissions: &[String],
        cmd_tx: &UnboundedSender<UiCommand>,
        images: &mut ImageCache,
    ) {
        let can_manage_permissions = has_permission(permissions, "MANAGE_PLUGIN_PERMISSIONS");
        if !can_manage_permissions && self.plugin_view_tab == 3 {
            self.plugin_view_tab = 0;
            self.ensure_plugin_tab(cmd_tx);
        }
        let plugin = self
            .data
            .get("admin.plugins")
            .and_then(|d| d.get("plugins"))
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(plugin_id))
            })
            .cloned()
            .unwrap_or_else(|| json!({ "id": plugin_id, "name": plugin_id }));
        let name = plugin
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(plugin_id)
            .to_string();
        let version = plugin.get("version").and_then(Value::as_str).unwrap_or("");
        let author = plugin.get("author").and_then(Value::as_str).unwrap_or("");
        let description = plugin
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        let homepage = plugin
            .get("homepage")
            .and_then(Value::as_str)
            .unwrap_or("");
        let load_error = plugin.get("loadError").and_then(Value::as_str);
        let logo_tex = plugin
            .get("logo")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("http"))
            .and_then(|u| images.texture(ui.ctx(), cmd_tx, u));
        egui::Frame::none()
            .fill(SIDEBAR)
            .stroke(egui::Stroke::new(1.0, BORDER))
            .rounding(6.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = logo_tex {
                        ui.add(
                            egui::Image::new(egui::load::SizedTexture::new(
                                tex,
                                egui::vec2(48.0, 48.0),
                            ))
                            .fit_to_exact_size(egui::vec2(48.0, 48.0)),
                        );
                    }
                    ui.vertical(|ui| {
                        let shown_name: String = if name.chars().count() > 28 {
                            format!("{}…", name.chars().take(27).collect::<String>())
                        } else {
                            name.clone()
                        };
                        ui.label(egui::RichText::new(shown_name).color(TEXT).strong().size(18.0));
                        ui.horizontal_wrapped(|ui| {
                            if !version.is_empty() {
                                ui.weak(format!("v{version}"));
                            }
                            if !author.is_empty() {
                                ui.weak(format!("af {author}"));
                            }
                            if !homepage.is_empty() {
                                let shown_url: String = if homepage.chars().count() > 38 {
                                    format!("{}…", homepage.chars().take(37).collect::<String>())
                                } else {
                                    homepage.to_string()
                                };
                                if ui
                                    .link(shown_url)
                                    .on_hover_text(format!("Åbn i browseren: {homepage}"))
                                    .clicked()
                                {
                                    open_url(homepage);
                                }
                                if ui.small_button("Kopiér link").clicked() {
                                    ui.ctx().copy_text(homepage.to_string());
                                }
                            }
                        });
                    });
                });
                if let Some(err) = load_error {
                    ui.colored_label(RED, format!("Kunne ikke indlæse: {err}"));
                }
                if !description.is_empty() {
                    ui.label(
                        egui::RichText::new(description)
                            .color(MUTED)
                            .size(12.5),
                    );
                }
            });
        ui.add_space(6.0);
        hint(ui, "Vælg en fane for tilføjelsen: Indstillinger ændrer dens opsætning. Kommandoer lader dig køre dens funktioner. Logs viser beskeder fra den. Rettigheder bestemmer, hvem der må bruge den.");
        let mut tab_labels = vec!["Indstillinger", "Kommandoer", "Logs"];
        if can_manage_permissions {
            tab_labels.push("Rettigheder");
        }
        ui.horizontal(|ui| {
            for (idx, label) in tab_labels.iter().enumerate() {
                if ui
                    .selectable_label(self.plugin_view_tab == idx, *label)
                    .clicked()
                {
                    self.plugin_view_tab = idx;
                    self.error = None;
                    self.message = None;
                    self.ensure_plugin_tab(cmd_tx);
                }
            }
        });
        ui.separator();
        match self.plugin_view_tab {
            0 => self.ui_plugin_settings(ui, plugin_id, state, cmd_tx),
            1 => self.ui_plugin_commands(ui, plugin_id, cmd_tx),
            2 => self.ui_plugin_logs(ui, plugin_id, cmd_tx),
            _ => {
                if can_manage_permissions {
                    self.ui_plugin_caps(ui, plugin_id, cmd_tx);
                }
            }
        }
    }

    fn ui_plugin_settings(
        &mut self,
        ui: &mut egui::Ui,
        plugin_id: &str,
        state: &ClientState,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        let key = format!("plugin.settings:{plugin_id}");
        if self.ui_loading(ui, &key) {
            return;
        }
        let data = self.data.get(&key).cloned().unwrap_or(Value::Null);
        let defs = data
            .get("definitions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if defs.is_empty() {
            ui.weak("Pluginet har ingen indstillinger.");
            return;
        }
        let secrets: Vec<String> = data
            .get("secretsSet")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let channels: Vec<(i64, String)> = state
            .channels
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        let roles: Vec<(i64, String)> = self
            .plugin_cap_roles
            .iter()
            .filter_map(|r| {
                let id = r.get("id").and_then(Value::as_i64)?;
                let name = r.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                Some((id, name))
            })
            .collect();

        let mut form = std::mem::take(&mut self.plugin_settings_form);
        let mut changed = false;
        for def in &defs {
            let k = def.get("key").and_then(Value::as_str).unwrap_or("");
            if k.is_empty() {
                continue;
            }
            let label = def.get("name").and_then(Value::as_str).unwrap_or(k);
            let desc = def.get("description").and_then(Value::as_str).unwrap_or("");
            let typ = def.get("type").and_then(Value::as_str).unwrap_or("string");
            let multiple = def.get("multiple").and_then(Value::as_bool).unwrap_or(false);
            ui.add_space(4.0);
            ui.label(egui::RichText::new(label).color(TEXT).strong());
            if !desc.is_empty() {
                ui.label(egui::RichText::new(desc).color(MUTED).size(11.5));
            } else {
                hint(ui, "Indstilling til tilføjelsen. Spørg tilføjelsens udvikler, hvis du er i tvivl.");
            }
            let current = form.get(k).cloned().unwrap_or(Value::Null);
            match typ {
                "boolean" => {
                    let mut b = current.as_bool().unwrap_or(false);
                    if ui.checkbox(&mut b, "").changed() {
                        form.insert(k.to_string(), json!(b));
                        changed = true;
                    }
                }
                "number" => {
                    let mut n = current.as_f64().unwrap_or(0.0);
                    if ui.add(egui::DragValue::new(&mut n).speed(0.1)).changed() {
                        let v = if n.fract() == 0.0 {
                            json!(n as i64)
                        } else {
                            json!(n)
                        };
                        form.insert(k.to_string(), v);
                        changed = true;
                    }
                }
                "secret" => {
                    let mut text = current.as_str().unwrap_or("").to_string();
                    let placeholder = if secrets.iter().any(|s| s == k) {
                        "Gemmer værdi – skriv for at ændre"
                    } else {
                        "Ikke sat"
                    };
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut text)
                                .password(true)
                                .hint_text(placeholder)
                                .desired_width((ui.available_width() - 8.0).clamp(160.0, 340.0)),
                        )
                        .changed()
                    {
                        form.insert(k.to_string(), json!(text));
                        changed = true;
                    }
                }
                "enum" => {
                    let options = def
                        .get("options")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if options.is_empty() {
                        ui.weak("Ingen valgmuligheder.");
                    } else if multiple {
                        let mut selected: Vec<String> = current
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut any_changed = false;
                        for opt in &options {
                            let val = opt.get("value").and_then(Value::as_str).unwrap_or("");
                            let lab = opt.get("label").and_then(Value::as_str).unwrap_or(val);
                            let mut on = selected.iter().any(|s| s == val);
                            if ui.checkbox(&mut on, lab).changed() {
                                if on {
                                    selected.push(val.to_string());
                                } else {
                                    selected.retain(|s| s != val);
                                }
                                any_changed = true;
                            }
                        }
                        if any_changed {
                            form.insert(k.to_string(), json!(selected));
                            changed = true;
                        }
                    } else {
                        let cur = current.as_str().unwrap_or("").to_string();
                        let cur_label = options
                            .iter()
                            .find(|o| o.get("value").and_then(Value::as_str) == Some(cur.as_str()))
                            .and_then(|o| o.get("label").and_then(Value::as_str))
                            .unwrap_or(&cur)
                            .to_string();
                        let mut picked: Option<String> = None;
                        egui::ComboBox::from_id_salt(format!("pset_{k}"))
                            .selected_text(cur_label)
                            .width((ui.available_width() - 8.0).clamp(140.0, 320.0))
                            .show_ui(ui, |ui| {
                                for opt in &options {
                                    let val = opt.get("value").and_then(Value::as_str).unwrap_or("");
                                    let lab = opt.get("label").and_then(Value::as_str).unwrap_or(val);
                                    if ui.selectable_label(cur == val, lab).clicked() {
                                        picked = Some(val.to_string());
                                    }
                                }
                            });
                        if let Some(v) = picked {
                            form.insert(k.to_string(), json!(v));
                            changed = true;
                        }
                    }
                }
                "channel" | "role" => {
                    let opts: Vec<(i64, String)> = if typ == "channel" {
                        channels.clone()
                    } else {
                        roles.clone()
                    };
                    if opts.is_empty() {
                        ui.weak(if typ == "channel" {
                            "Ingen kanaler fundet."
                        } else {
                            "Ingen roller fundet."
                        });
                    } else if multiple {
                        let mut selected: Vec<i64> = current
                            .as_array()
                            .map(|a| a.iter().filter_map(Value::as_i64).collect())
                            .unwrap_or_default();
                        let mut any_changed = false;
                        for (id, name) in &opts {
                            let mut on = selected.contains(id);
                            if ui.checkbox(&mut on, name).changed() {
                                if on {
                                    selected.push(*id);
                                } else {
                                    selected.retain(|x| x != id);
                                }
                                any_changed = true;
                            }
                        }
                        if any_changed {
                            form.insert(k.to_string(), json!(selected));
                            changed = true;
                        }
                    } else {
                        let cur = current.as_i64().unwrap_or(0);
                        let cur_label = opts
                            .iter()
                            .find(|(id, _)| *id == cur)
                            .map(|(_, n)| n.clone())
                            .unwrap_or_else(|| "Ingen".to_string());
                        let mut picked: Option<i64> = None;
                        egui::ComboBox::from_id_salt(format!("pref_{k}"))
                            .selected_text(cur_label)
                            .width((ui.available_width() - 8.0).clamp(140.0, 320.0))
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(cur == 0, "Ingen").clicked() {
                                    picked = Some(0);
                                }
                                for (id, name) in &opts {
                                    if ui.selectable_label(cur == *id, name).clicked() {
                                        picked = Some(*id);
                                    }
                                }
                            });
                        if let Some(v) = picked {
                            form.insert(k.to_string(), json!(v));
                            changed = true;
                        }
                    }
                }
                _ => {
                    let mut text = current
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| current.to_string());
                    if ui
                        .add(
                            egui::TextEdit::multiline(&mut text)
                                .desired_rows(2)
                                .desired_width((ui.available_width() - 8.0).clamp(160.0, 420.0)),
                        )
                        .changed()
                    {
                        form.insert(k.to_string(), json!(text));
                        changed = true;
                    }
                }
            }
        }
        self.plugin_settings_form = form;
        let _ = changed;
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem indstillinger").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .on_hover_text("Gemmer de ændrede indstillinger for tilføjelsen.")
            .clicked()
        {
            let mut updates: Vec<(String, Value)> = Vec::new();
            for def in &defs {
                let k = def.get("key").and_then(Value::as_str).unwrap_or("");
                let typ = def.get("type").and_then(Value::as_str).unwrap_or("string");
                let Some(value) = self.plugin_settings_form.get(k).cloned() else {
                    continue;
                };
                let saved = self
                    .plugin_settings_saved
                    .get(k)
                    .cloned()
                    .unwrap_or(Value::Null);
                if value == saved {
                    continue;
                }
                if typ == "secret" && value.as_str().unwrap_or("").is_empty() {
                    continue;
                }
                if value.is_null() {
                    continue;
                }
                updates.push((k.to_string(), value));
            }
            if updates.is_empty() {
                self.message = Some("Ingen ændringer at gemme.".to_string());
            } else {
                for (key_name, value) in updates {
                    self.mutate(
                        cmd_tx,
                        &format!("plugin.settings.edit:{plugin_id}"),
                        "plugins.updateSetting",
                        Some(json!({
                            "pluginId": plugin_id,
                            "key": key_name,
                            "value": value
                        })),
                        "Plugin-indstillinger gemt.",
                    );
                }
            }
        }
    }

    fn ui_plugin_commands(
        &mut self,
        ui: &mut egui::Ui,
        plugin_id: &str,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        let key = format!("plugin.commands:{plugin_id}");
        if self.ui_loading(ui, &key) {
            return;
        }
        let map = self.data.get(&key).cloned().unwrap_or(Value::Null);
        let cmds = map
            .get(plugin_id)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if cmds.is_empty() {
            ui.weak("Pluginet har ingen kommandoer.");
            return;
        }
        let names: Vec<String> = cmds
            .iter()
            .filter_map(|c| c.get("name").and_then(Value::as_str).map(String::from))
            .collect();
        if self
            .plugin_selected_command
            .as_ref()
            .map(|c| !names.contains(c))
            .unwrap_or(true)
        {
            self.plugin_selected_command = names.first().cloned();
            self.plugin_command_args.clear();
            self.plugin_command_result = None;
        }
        let selected = self
            .plugin_selected_command
            .clone()
            .unwrap_or_else(|| names.first().cloned().unwrap_or_default());
        hint(ui, "Vælg en kommando fra tilføjelsen. Udfyld de felter, den beder om, og tryk Kør kommando.");
        ui.horizontal(|ui| {
            ui.label("Kommando:");
            egui::ComboBox::from_id_salt("plugin_cmd_select")
                .selected_text(selected.clone())
                .width((ui.available_width() - 80.0).clamp(140.0, 300.0))
                .show_ui(ui, |ui| {
                    for n in &names {
                        if ui.selectable_label(selected == *n, n).clicked() {
                            self.plugin_selected_command = Some(n.clone());
                            self.plugin_command_args.clear();
                            self.plugin_command_result = None;
                        }
                    }
                });
        });
        let Some(cmd) = cmds
            .iter()
            .find(|c| c.get("name").and_then(Value::as_str) == Some(selected.as_str()))
            .cloned()
        else {
            return;
        };
        let desc = cmd.get("description").and_then(Value::as_str).unwrap_or("");
        if !desc.is_empty() {
            ui.label(egui::RichText::new(desc).color(MUTED).size(12.0));
        }
        let args = cmd
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut missing = false;
        for arg in &args {
            let aname = arg.get("name").and_then(Value::as_str).unwrap_or("");
            let atype = arg.get("type").and_then(Value::as_str).unwrap_or("string");
            let required = arg.get("required").and_then(Value::as_bool).unwrap_or(false);
            let adesc = arg.get("description").and_then(Value::as_str).unwrap_or("");
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!(
                    "{aname} ({atype}){}",
                    if required { " *" } else { "" }
                ))
                .color(TEXT)
                .strong(),
            );
            if !adesc.is_empty() {
                ui.label(egui::RichText::new(adesc).color(MUTED).size(11.5));
            }
            let mut val = if atype == "boolean" {
                self.plugin_command_args
                    .get(aname)
                    .cloned()
                    .unwrap_or_else(|| "false".to_string())
            } else {
                self.plugin_command_args
                    .get(aname)
                    .cloned()
                    .unwrap_or_default()
            };
            if atype == "boolean" {
                egui::ComboBox::from_id_salt(format!("pcmd_arg_{aname}"))
                    .selected_text(if val == "true" { "true" } else { "false" })
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(val == "true", "true").clicked() {
                            val = "true".to_string();
                        }
                        if ui.selectable_label(val == "false", "false").clicked() {
                            val = "false".to_string();
                        }
                    });
            } else {
                ui.add(
                    egui::TextEdit::singleline(&mut val)
                        .hint_text(format!("Værdi for {aname}"))
                        .desired_width((ui.available_width() - 8.0).clamp(160.0, 340.0)),
                );
            }
            if required && val.trim().is_empty() {
                missing = true;
            }
            self.plugin_command_args.insert(aname.to_string(), val);
        }
        ui.add_space(8.0);
        if ui
            .add_enabled(
                !missing,
                egui::Button::new(egui::RichText::new("Kør kommando").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            let mut arg_map = serde_json::Map::new();
            for arg in &args {
                let aname = arg.get("name").and_then(Value::as_str).unwrap_or("");
                let atype = arg.get("type").and_then(Value::as_str).unwrap_or("string");
                let raw = self
                    .plugin_command_args
                    .get(aname)
                    .cloned()
                    .unwrap_or_default();
                if raw.trim().is_empty() {
                    continue;
                }
                let value = match atype {
                    "number" => raw
                        .parse::<i64>()
                        .map(|n| json!(n))
                        .or_else(|_| raw.parse::<f64>().map(|n| json!(n)))
                        .unwrap_or_else(|_| json!(raw)),
                    "boolean" => json!(raw == "true"),
                    _ => json!(raw),
                };
                arg_map.insert(aname.to_string(), value);
            }
            self.plugin_command_result = None;
            let _ = cmd_tx.send(UiCommand::PluginExecuteCommand {
                plugin_id: plugin_id.to_string(),
                command_name: selected.clone(),
                args: Value::Object(arg_map),
            });
        }
        if let Some(result) = self.plugin_command_result.clone() {
            ui.add_space(8.0);
            match result {
                Ok(v) => {
                    ui.colored_label(GREEN, "Resultat:");
                    let pretty = serde_json::to_string_pretty(&v).unwrap_or_default();
                    ui.label(
                        egui::RichText::new(pretty)
                            .monospace()
                            .size(11.5)
                            .color(TEXT),
                    );
                }
                Err(e) => {
                    ui.colored_label(RED, format!("Fejl: {e}"));
                }
            }
        }
    }

    fn ui_plugin_logs(
        &mut self,
        ui: &mut egui::Ui,
        plugin_id: &str,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        let key = format!("plugin.logs:{plugin_id}");
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Logs fra tilføjelsen")
                    .color(TEXT)
                    .strong(),
            );
            if ui.button("Opdater").on_hover_text("Henter de nyeste beskeder fra tilføjelsen.").clicked() {
                self.data.remove(&key);
                self.loading.remove(&key);
                self.query(
                    cmd_tx,
                    &key,
                    "plugins.getLogs",
                    Some(json!({ "pluginId": plugin_id })),
                );
            }
            if self.loading.contains(&key) {
                ui.spinner();
            }
        });
        hint(ui, "Her vises beskeder og fejl fra tilføjelsen. De kan hjælpe med at finde ud af, hvorfor noget ikke virker.");
        if self.ui_loading(ui, &key) {
            return;
        }
        let mut logs = self
            .data
            .get(&key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        logs.sort_by_key(|l| l.get("timestamp").and_then(Value::as_i64).unwrap_or(0));
        let info = logs
            .iter()
            .filter(|l| l.get("type").and_then(Value::as_str) == Some("info"))
            .count();
        let errors = logs
            .iter()
            .filter(|l| l.get("type").and_then(Value::as_str) == Some("error"))
            .count();
        let debug = logs
            .iter()
            .filter(|l| l.get("type").and_then(Value::as_str) == Some("debug"))
            .count();
        ui.label(
            egui::RichText::new(format!(
                "Info: {info}   Fejl: {errors}   Debug: {debug}   I alt: {}",
                logs.len()
            ))
            .color(MUTED)
            .size(11.5),
        );
        if logs.is_empty() {
            ui.weak("Ingen logs endnu.");
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(320.0)
            .show(ui, |ui| {
                for log in &logs {
                    let typ = log.get("type").and_then(Value::as_str).unwrap_or("info");
                    let ts = log.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
                    let msg = log.get("message").and_then(Value::as_str).unwrap_or("");
                    let time = chrono::DateTime::from_timestamp_millis(ts)
                        .map(|dt| dt.format("%H:%M:%S").to_string())
                        .unwrap_or_default();
                    let color = match typ {
                        "error" => RED,
                        "debug" => MUTED,
                        _ => GREEN,
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(time).color(MUTED).monospace().size(11.0),
                        );
                        ui.label(
                            egui::RichText::new(format!("[{typ}]"))
                                .color(color)
                                .monospace()
                                .size(11.0),
                        );
                        ui.label(
                            egui::RichText::new(msg).color(TEXT).monospace().size(11.0),
                        );
                    });
                }
            });
    }

    fn ui_plugin_caps(
        &mut self,
        ui: &mut egui::Ui,
        plugin_id: &str,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        let key = format!("plugin.caps:{plugin_id}");
        if self.ui_loading(ui, &key) {
            return;
        }
        let data = self.data.get(&key).cloned().unwrap_or(Value::Null);
        let caps = data
            .get("capabilities")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if caps.is_empty() {
            ui.weak("Pluginet har ingen rettigheder eller kommandoer at styre.");
            return;
        }
        let roles: Vec<(i64, String)> = self
            .plugin_cap_roles
            .iter()
            .filter_map(|r| {
                let id = r.get("id").and_then(Value::as_i64)?;
                if id == 0 {
                    return None;
                }
                let name = r.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                Some((id, name))
            })
            .collect();
        hint(ui, "Her bestemmer du, hvem der må bruge tilføjelsens funktioner. Vælg 'Alle' for alle brugere, eller vælg en rolle for at vælge den ene rolle ad gangen.");
        ui.horizontal_wrapped(|ui| {
            ui.label("Målgruppe:");
            let selected = self
                .plugin_cap_audience
                .and_then(|id| roles.iter().find(|(rid, _)| *rid == id))
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| "Alle".to_string());
            egui::ComboBox::from_id_salt("plugin_cap_audience")
                .selected_text(selected)
                .width((ui.available_width() - 100.0).clamp(140.0, 260.0))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.plugin_cap_audience, None, "Alle");
                    for (rid, name) in &roles {
                        ui.selectable_value(&mut self.plugin_cap_audience, Some(*rid), name);
                    }
                });
        });
        ui.label(
            egui::RichText::new(
                "Vælg \"Alle\" for at slå en rettighed til/fra for alle. Vælg en rolle for at vælge, hvilke roller der har adgang.",
            )
            .color(MUTED)
            .size(11.0),
        );
        ui.add_space(6.0);
        for cap in &caps {
            let ctype = cap.get("type").and_then(Value::as_str).unwrap_or("");
            let cname = cap.get("name").and_then(Value::as_str).unwrap_or("");
            let cdesc = cap.get("description").and_then(Value::as_str).unwrap_or("");
            let ckey = format!("{ctype}:{cname}");
            let entry = self.plugin_caps_form.get(&ckey).cloned().unwrap_or_else(|| {
                json!({ "configured": false, "mode": "public", "roleIds": [] })
            });
            let configured = entry.get("configured").and_then(Value::as_bool).unwrap_or(false);
            let mode = entry
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("public")
                .to_string();
            let mut role_ids: Vec<i64> = entry
                .get("roleIds")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            ui.add_space(3.0);
            ui.label(
                egui::RichText::new(format!("{cname}  ({ctype})"))
                    .color(TEXT)
                    .strong(),
            );
            if !cdesc.is_empty() {
                ui.label(egui::RichText::new(cdesc).color(MUTED).size(11.5));
            }
            let mut new_entry: Option<Value> = None;
            if let Some(rid) = self.plugin_cap_audience {
                if let Some((_, role_name)) = roles.iter().find(|(id, _)| *id == rid) {
                    let mut on = role_ids.contains(&rid);
                    if ui
                        .checkbox(&mut on, format!("Tillad for rollen {role_name}"))
                        .changed()
                    {
                        if on {
                            role_ids.push(rid);
                        } else {
                            role_ids.retain(|x| *x != rid);
                        }
                        new_entry = Some(json!({
                            "configured": true,
                            "mode": mode,
                            "roleIds": role_ids
                        }));
                    }
                }
            } else {
                let mut public = mode == "public";
                if ui.checkbox(&mut public, "Offentlig for alle").changed() {
                    new_entry = Some(json!({
                        "configured": true,
                        "mode": if public { "public" } else { "restricted" },
                        "roleIds": role_ids
                    }));
                }
            }
            if let Some(v) = new_entry {
                self.plugin_caps_form.insert(ckey.clone(), v);
            }
            let entry_now = self.plugin_caps_form.get(&ckey).cloned().unwrap_or(entry);
            let configured_now = entry_now
                .get("configured")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mode_now = entry_now
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("public");
            ui.horizontal(|ui| {
                let status = if !configured_now {
                    "Standard".to_string()
                } else if mode_now == "public" {
                    "Offentlig".to_string()
                } else {
                    format!("Begrænset ({} roller)", role_ids.len())
                };
                ui.label(egui::RichText::new(status).color(MUTED).size(11.0));
                if ui.small_button("Nulstil").clicked() {
                    let default_access = cap.get("defaultAccess").cloned().unwrap_or_else(|| json!({}));
                    let dmode = default_access
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("public");
                    let droles = default_access
                        .get("roleIds")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    self.plugin_caps_form.insert(
                        ckey.clone(),
                        json!({ "configured": false, "mode": dmode, "roleIds": droles }),
                    );
                }
            });
        }
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem rettigheder").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .on_hover_text("Gemmer hvem der må bruge tilføjelsens funktioner.")
            .clicked()
        {
            let mut actions: Vec<Value> = Vec::new();
            for cap in &caps {
                let ctype = cap.get("type").and_then(Value::as_str).unwrap_or("");
                let cname = cap.get("name").and_then(Value::as_str).unwrap_or("");
                let ckey = format!("{ctype}:{cname}");
                let Some(entry) = self.plugin_caps_form.get(&ckey).cloned() else {
                    continue;
                };
                let saved = self
                    .plugin_caps_saved
                    .get(&ckey)
                    .cloned()
                    .unwrap_or(Value::Null);
                if entry == saved {
                    continue;
                }
                let configured = entry.get("configured").and_then(Value::as_bool).unwrap_or(false);
                if configured {
                    let mode = entry.get("mode").and_then(Value::as_str).unwrap_or("public");
                    let role_ids = entry
                        .get("roleIds")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    actions.push(json!({
                        "path": "plugins.setCapabilityAccess",
                        "input": {
                            "pluginId": plugin_id,
                            "type": ctype,
                            "name": cname,
                            "mode": mode,
                            "roleIds": role_ids
                        }
                    }));
                } else {
                    actions.push(json!({
                        "path": "plugins.resetCapabilityAccess",
                        "input": {
                            "pluginId": plugin_id,
                            "type": ctype,
                            "name": cname
                        }
                    }));
                }
            }
            if actions.is_empty() {
                self.message = Some("Ingen ændringer at gemme.".to_string());
            } else {
                for action in actions {
                    let path = action.get("path").and_then(Value::as_str).unwrap_or("");
                    let input = action.get("input").cloned();
                    self.mutate(
                        cmd_tx,
                        &format!("plugin.caps.edit:{plugin_id}"),
                        path,
                        input,
                        "Plugin-rettigheder gemt.",
                    );
                }
            }
        }
    }

    fn ui_loading(&self, ui: &mut egui::Ui, key: &str) -> bool {
        if self.data.contains_key(key) {
            return false;
        }
        if self.loading.contains(key) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Henter...");
            });
        } else {
            ui.weak("Ingen data.");
        }
        true
    }

    // ------------------------------------------------------------------ General
    fn ui_general(
        &mut self,
        ui: &mut egui::Ui,
        cmd_tx: &UnboundedSender<UiCommand>,
        base_url: &str,
        images: &mut ImageCache,
    ) {
        if !self.settings_loaded {
            if self.loading.contains("admin.settings") {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Henter indstillinger...");
                });
            }
            return;
        }
        ui.heading(egui::RichText::new("Generelt").color(TEXT));
        hint(ui, "Her bestemmer du navn, adgang og hvilke funktioner hele serveren skal have.");
        ui.add_space(4.0);
        let label_w = (ui.available_width() * 0.36).clamp(110.0, 190.0);
        let field_w = (ui.available_width() - label_w - 24.0).clamp(140.0, 340.0);
        egui::Grid::new("admin_general_grid")
            .num_columns(2)
            .min_col_width(label_w)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.label("Servernavn");
                    hint(ui, "Navnet alle brugere ser øverst i kanaloversigten. Brug 2 til 24 tegn.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .desired_width(field_w)
                        .char_limit(24),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Beskrivelse");
                    hint(ui, "En kort tekst om serveren. Den vises på forsiden og i oversigten.");
                });
                ui.add(
                    egui::TextEdit::multiline(&mut self.description)
                        .desired_width(field_w)
                        .desired_rows(2)
                        .char_limit(128),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Serveradgangskode");
                    hint(ui, "En kode, som nye brugere skal skrive for at komme ind. Lad feltet være tomt, hvis der ikke skal være en kode.");
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(field_w)
                        .hint_text("Ingen adgangskode"),
                );
                ui.end_row();
                ui.vertical(|ui| {
                    ui.label("Server-ID");
                    hint(ui, "Et fast nummer, som serveren bruger. Det kan ikke ændres her.");
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&self.server_id).color(MUTED).monospace(),
                    )
                    .wrap(),
                );
                ui.end_row();
            });
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("Serverlogo").color(MUTED).size(12.0).strong(),
        );
        hint(ui, "Billedet, der vises ved servernavnet. Skriv stien til en billedfil på computeren, og tryk Upload logo.");
        let logo_tex = self
            .data
            .get("admin.settings")
            .and_then(|v| v.get("logo"))
            .filter(|l| !l.is_null())
            .and_then(|l| images::file_url(base_url, l))
            .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
        if let Some(tex) = logo_tex {
            ui.add(
                egui::Image::new(egui::load::SizedTexture::new(tex, egui::vec2(64.0, 64.0)))
                    .fit_to_exact_size(egui::vec2(64.0, 64.0)),
            );
        }
        ui.horizontal(|ui| {
            ui.colored_label(
                if self.logo_name.is_empty() { MUTED } else { GREEN },
                if self.logo_name.is_empty() {
                    "Intet logo".to_string()
                } else {
                    format!("Logo: {}", self.logo_name)
                },
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.logo_path)
                    .hint_text("Sti til billedfil")
                    .desired_width(260.0),
            );
            let path = self.logo_path.trim().to_string();
            if ui
                .add_enabled(!path.is_empty(), egui::Button::new("Upload logo"))
                .clicked()
            {
                self.error = None;
                self.message = Some("Uploader logo...".to_string());
                let _ = cmd_tx.send(UiCommand::UploadServerLogo {
                    file_path: Some(path),
                });
            }
            if ui
                .add_enabled(!self.logo_name.is_empty(), egui::Button::new("Fjern logo"))
                .clicked()
            {
                self.error = None;
                self.message = Some("Fjerner logo...".to_string());
                let _ = cmd_tx.send(UiCommand::UploadServerLogo { file_path: None });
            }
        });
        ui.add_space(10.0);
        ui.checkbox(&mut self.allow_new_users, "Tillad nye brugere");
        hint(ui, "Lad nye personer oprette en konto på serveren uden invitation.");
        ui.checkbox(
            &mut self.only_ask_password_first_join,
            "Spørg kun om adgangskode ved første login",
        );
        hint(ui, "Spørg kun om serverens adgangskode første gang, en bruger logger ind.");
        ui.checkbox(&mut self.direct_messages, "Tillad direkte beskeder");
        hint(ui, "Lad brugere sende private beskeder til hinanden.");
        ui.checkbox(&mut self.enable_plugins, "Aktivér plugins");
        hint(ui, "Slå serverens tilføjelser til eller fra. En plugin er et ekstra program, der giver nye funktioner.");
        ui.checkbox(&mut self.simulcast, "Send video i flere kvaliteter (simulcast)");
        hint(ui, "Sender videoen i flere kvaliteter, så brugere med dårligt internet kan vælge en lavere kvalitet.");
        ui.checkbox(&mut self.enable_search, "Aktivér søgning");
        hint(ui, "Lad brugere søge i beskeder og filer på serveren.");
        ui.checkbox(&mut self.link_previews, "Aktivér link-forhåndsvisning");
        hint(ui, "Vis et lille billede og en titel fra links, som folk skriver.");
        ui.checkbox(&mut self.welcome_dialog, "Vis velkomstvindue");
        hint(ui, "Vis en lille velkomst til nye brugere første gang, de logger ind.");
        ui.checkbox(&mut self.metrics, "Indsaml statistik om serveren");
        hint(ui, "Gemmer tal om serverens forbrug, fx hvor hårdt computeren arbejder, og hvor mange beskeder der sendes. Tallene vises under fanen Metrics.");
        ui.add_space(12.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem indstillinger").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            if self.name.trim().chars().count() < 2 {
                self.message = None;
                self.error = Some("Servernavnet skal være mindst 2 tegn.".to_string());
            } else {
                let password = if self.password.is_empty() {
                    Value::Null
                } else {
                    json!(self.password)
                };
                let settings = json!({
                    "name": self.name.trim(),
                    "description": self.description.trim(),
                    "password": password,
                    "onlyAskForPasswordOnFirstJoin": self.only_ask_password_first_join,
                    "allowNewUsers": self.allow_new_users,
                    "directMessagesEnabled": self.direct_messages,
                    "enablePlugins": self.enable_plugins,
                    "webRtcSimulcastEnabled": self.simulcast,
                    "enableSearch": self.enable_search,
                    "enableLinkPreviews": self.link_previews,
                    "showWelcomeDialog": self.welcome_dialog,
                    "metricsEnabled": self.metrics,
                });
                self.mutate(
                    cmd_tx,
                    "admin.general",
                    "others.updateSettings",
                    Some(settings),
                    "Serverindstillingerne er gemt.",
                );
            }
        }
    }

    // -------------------------------------------------------------------- Roles
    fn ui_roles(&mut self, ui: &mut egui::Ui, cmd_tx: &UnboundedSender<UiCommand>) {
        ui.heading(egui::RichText::new("Roller").color(TEXT));
        hint(ui, "En rolle er en gruppe af regler, som brugere kan få. Vælg en rolle til venstre for at se og ændre, hvad brugere med rollen må.");
        if self.ui_loading(ui, "admin.roles") {
            return;
        }
        let roles = self
            .data
            .get("admin.roles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if roles.is_empty() {
            ui.weak("Ingen roller fundet.");
            return;
        }
        if self.selected_role.is_none()
            || !roles
                .iter()
                .any(|r| r.get("id").and_then(Value::as_i64) == self.selected_role)
        {
            self.selected_role = roles.first().and_then(|r| r.get("id").and_then(Value::as_i64));
        }
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(230.0);
                for role in &roles {
                    let id = role.get("id").and_then(Value::as_i64).unwrap_or(0);
                    let name = role.get("name").and_then(Value::as_str).unwrap_or("");
                    let is_default = role.get("isDefault").and_then(Value::as_bool).unwrap_or(false);
                    let label = if is_default {
                        format!("{name}  (standard)")
                    } else {
                        name.to_string()
                    };
                    if ui
                        .selectable_label(self.selected_role == Some(id), label)
                        .clicked()
                    {
                        self.selected_role = Some(id);
                        self.confirm_delete_role = false;
                    }
                }
                hint(ui, "Klik på en rolle for at redigere den. Rollen mærket (standard) får nye brugere automatisk.");
                ui.add_space(8.0);
                if ui.button("+ Ny rolle").on_hover_text("Opretter en ny rolle, som du bagefter kan give rettigheder.").clicked() {
                    self.mutate(
                        cmd_tx,
                        "admin.roles.edit",
                        "roles.add",
                        None,
                        "Rollen er oprettet.",
                    );
                }
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_min_width(440.0);
                let Some(selected) = self.selected_role else {
                    return;
                };
                let Some(role) = roles
                    .iter()
                    .find(|r| r.get("id").and_then(Value::as_i64) == Some(selected))
                    .cloned()
                else {
                    return;
                };
                if self.role_loaded_id != Some(selected) {
                    self.role_name = role.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    self.role_color = role.get("color").and_then(Value::as_str).unwrap_or("#ffffff").to_string();
                    self.role_permissions = role
                        .get("permissions")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    self.role_quota_override = role
                        .get("storageQuotaOverrideEnabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let bytes = role
                        .get("storageSpaceQuota")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    self.role_quota_gb = bytes / (1024.0 * 1024.0 * 1024.0);
                    self.role_loaded_id = Some(selected);
                    self.confirm_delete_role = false;
                }
                let is_owner = selected == 1;
                let is_default = role.get("isDefault").and_then(Value::as_bool).unwrap_or(false);
                let is_persistent = role.get("isPersistent").and_then(Value::as_bool).unwrap_or(false);
                ui.label(
                    egui::RichText::new("Rediger rolle").color(TEXT).strong(),
                );
                if is_default {
                    ui.colored_label(MUTED, "Dette er serverens standardrolle for nye brugere.");
                }
                if is_owner {
                    ui.colored_label(MUTED, "Ejer-rollen har alle rettigheder og kan ikke begrænses.");
                }
                hint(ui, "Navnet og farven vises ved brugere, som har rollen. Farven skrives som en kode, fx #ff0000 for rød.");
                ui.horizontal(|ui| {
                    ui.label("Navn");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.role_name)
                            .desired_width(220.0)
                            .char_limit(26),
                    );
                    ui.label("Farve");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.role_color)
                            .desired_width(90.0)
                            .char_limit(7),
                    );
                });
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Rettigheder").color(MUTED).size(12.0).strong());
                hint(ui, "Sæt flueben ved det, brugere med rollen må. Fjern fluebenet for at forbyde det. 'Administrer' betyder, at de må oprette, ændre eller slette ting.");
                let all_perms: Vec<(&str, &str)> = ALL_PERMISSIONS
                    .iter()
                    .chain(EXTRA_PERMISSIONS.iter())
                    .copied()
                    .collect();
                egui::ScrollArea::vertical()
                    .id_salt("role_perms_scroll")
                    .max_height(200.0)
                    .show(ui, |ui| {
                        for (perm, label) in &all_perms {
                            let mut checked = is_owner || self.role_permissions.contains(*perm);
                            let resp = ui.add_enabled(
                                !is_owner,
                                egui::Checkbox::new(&mut checked, *label),
                            );
                            if resp.changed() {
                                if checked {
                                    self.role_permissions.insert(perm.to_string());
                                } else {
                                    self.role_permissions.remove(*perm);
                                }
                            }
                            hint(ui, permission_hint(perm));
                        }
                    });
                ui.add_space(6.0);
                ui.checkbox(
                    &mut self.role_quota_override,
                    "Tilsidesæt brugerens lagerkvote",
                );
                hint(ui, "Slå til for at give brugere med rollen en anden grænse for, hvor meget de må uploade, end standarden.");
                hint(ui, "Største samlede mængde filer, hver bruger med rollen må uploade. 0 betyder ingen grænse. 1 GB er ca. 1.000 billeder.");
                ui.horizontal(|ui| {
                    ui.label("Lagerkvote pr. bruger (GB, 0 = ubegrænset)");
                    ui.add_enabled(
                        self.role_quota_override,
                        egui::DragValue::new(&mut self.role_quota_gb)
                            .range(0.0..=1024.0)
                            .speed(0.5),
                    );
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Gem rolle").color(WHITE).strong())
                                .fill(BLURPLE),
                        )
                        .clicked()
                    {
                        if self.role_name.trim().is_empty() {
                            self.message = None;
                            self.error = Some("Rolleans navn må ikke være tomt.".to_string());
                        } else {
                            let permissions: Vec<String> = all_perms
                                .iter()
                                .filter(|(p, _)| is_owner || self.role_permissions.contains(*p))
                                .map(|(p, _)| p.to_string())
                                .collect();
                            let quota_bytes = (self.role_quota_gb * 1024.0 * 1024.0 * 1024.0) as i64;
                            self.mutate(
                                cmd_tx,
                                "admin.roles.edit",
                                "roles.update",
                                Some(json!({
                                    "roleId": selected,
                                    "name": self.role_name.trim(),
                                    "color": self.role_color.trim(),
                                    "permissions": permissions,
                                    "storageQuotaOverrideEnabled": self.role_quota_override,
                                    "storageSpaceQuota": quota_bytes,
                                })),
                                "Rollen er opdateret.",
                            );
                        }
                    }
                    if ui
                        .add_enabled(
                            !is_default && !is_owner,
                            egui::Button::new("Sæt som standard"),
                        )
                        .on_hover_text("Nye brugere får denne rolle automatisk.")
                        .clicked()
                    {
                        self.mutate(
                            cmd_tx,
                            "admin.roles.edit",
                            "roles.setDefault",
                            Some(json!({ "roleId": selected })),
                            "Standardrollen er opdateret.",
                        );
                    }
                    if ui
                        .add_enabled(
                            !is_default && !is_persistent,
                            egui::Button::new("Slet"),
                        )
                        .on_hover_text("Sletter rollen. Brugere, der havde den, får standardrollen i stedet.")
                        .clicked()
                    {
                        self.confirm_delete_role = true;
                    }
                });
                if self.confirm_delete_role {
                    ui.horizontal(|ui| {
                        ui.colored_label(WARN, "Slet rollen? Brugere falder tilbage til standardrollen.");
                        if ui.button("Ja, slet").clicked() {
                            self.confirm_delete_role = false;
                            self.mutate(
                                cmd_tx,
                                "admin.roles.edit",
                                "roles.delete",
                                Some(json!({ "roleId": selected })),
                                "Rollen er slettet.",
                            );
                            self.selected_role = None;
                        }
                        if ui.button("Annuller").clicked() {
                            self.confirm_delete_role = false;
                        }
                    });
                }
            });
        });
    }

    // ------------------------------------------------------------------- Emojis
    fn ui_emojis(
        &mut self,
        ui: &mut egui::Ui,
        cmd_tx: &UnboundedSender<UiCommand>,
        base_url: &str,
        images: &mut ImageCache,
    ) {
        ui.heading(egui::RichText::new("Emojis").color(TEXT));
        hint(ui, "Serverens tilpassede emojis. Vælg en til venstre for at redigere eller slette, eller upload en ny. De bruges i beskeder som :navn:.");
        if self.ui_loading(ui, "admin.emojis") {
            return;
        }
        let emojis = self
            .data
            .get("admin.emojis")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if emojis.is_empty() {
            ui.weak("Ingen tilpassede emojis endnu.");
        }
        let query = self.emoji_search.trim().to_lowercase();
        let filtered: Vec<Value> = emojis
            .iter()
            .filter(|e| {
                query.is_empty()
                    || e.get("name")
                        .and_then(Value::as_str)
                        .map(|n| n.to_lowercase().contains(&query))
                        .unwrap_or(false)
            })
            .cloned()
            .collect();
        if self
            .selected_emoji
            .and_then(|id| emojis.iter().find(|e| e.get("id").and_then(Value::as_i64) == Some(id)))
            .is_none()
        {
            self.selected_emoji = emojis
                .first()
                .and_then(|e| e.get("id").and_then(Value::as_i64));
        }
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(230.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.emoji_search)
                        .hint_text("Søg emoji...")
                        .desired_width(220.0),
                );
                hint(ui, "Skriv et navn for at finde en emoji.");
                egui::ScrollArea::vertical()
                    .id_salt("admin_emoji_list")
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for e in &filtered {
                            let id = e.get("id").and_then(Value::as_i64).unwrap_or(0);
                            let name = e.get("name").and_then(Value::as_str).unwrap_or("");
                            let tex = images::emoji_file_url(base_url, e)
                                .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
                            let selected = self.selected_emoji == Some(id);
                            ui.horizontal(|ui| {
                                if let Some(tex) = tex {
                                    ui.add(
                                        egui::Image::new(egui::load::SizedTexture::new(
                                            tex,
                                            egui::vec2(20.0, 20.0),
                                        ))
                                        .fit_to_exact_size(egui::vec2(20.0, 20.0)),
                                    );
                                }
                                if ui
                                    .selectable_label(
                                        selected,
                                        egui::RichText::new(format!(":{name}:")).size(13.0),
                                    )
                                    .clicked()
                                {
                                    self.selected_emoji = Some(id);
                                    self.confirm_delete_emoji = None;
                                }
                            });
                        }
                    });
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_min_width(360.0);
                let Some(selected) = self.selected_emoji else {
                    ui.weak("Vælg en emoji.");
                    return;
                };
                let Some(e) = emojis
                    .iter()
                    .find(|e| e.get("id").and_then(Value::as_i64) == Some(selected))
                    .cloned()
                else {
                    ui.weak("Vælg en emoji.");
                    return;
                };
                let id = selected;
                let name = e.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let creator = e
                    .get("user")
                    .and_then(|u| u.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                ui.label(egui::RichText::new("Rediger emoji").color(TEXT).strong());
                let tex = images::emoji_file_url(base_url, &e)
                    .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
                if let Some(tex) = tex {
                    ui.add(
                        egui::Image::new(egui::load::SizedTexture::new(
                            tex,
                            egui::vec2(96.0, 96.0),
                        ))
                        .fit_to_exact_size(egui::vec2(96.0, 96.0)),
                    );
                } else {
                    ui.label(egui::RichText::new(format!(":{name}:")).size(28.0));
                }
                if !creator.is_empty() {
                    ui.weak(format!("af {creator}"));
                }
                hint(ui, "Navnet bruges i beskeder som :navn:. Brug kun bogstaver, tal og bindestreg.");
                ui.horizontal(|ui| {
                    ui.label("Navn");
                    let buf = self
                        .emoji_names
                        .entry(id)
                        .or_insert_with(|| name.clone());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(200.0)
                            .char_limit(32),
                    );
                    let new_name = buf.trim().to_string();
                    if ui
                        .add_enabled(
                            !new_name.is_empty() && new_name != name,
                            egui::Button::new("Gem"),
                        )
                        .clicked()
                    {
                        self.mutate(
                            cmd_tx,
                            "admin.emojis.edit",
                            "emojis.update",
                            Some(json!({ "emojiId": id, "name": new_name })),
                            "Emojien er opdateret.",
                        );
                    }
                    if ui.button("Slet").clicked() {
                        self.confirm_delete_emoji = Some(id);
                    }
                });
                if self.confirm_delete_emoji == Some(id) {
                    ui.horizontal(|ui| {
                        ui.colored_label(WARN, "Slet emojien?");
                        if ui.button("Ja, slet").clicked() {
                            self.confirm_delete_emoji = None;
                            self.mutate(
                                cmd_tx,
                                "admin.emojis.edit",
                                "emojis.delete",
                                Some(json!({ "emojiId": id })),
                                "Emojien er slettet.",
                            );
                        }
                        if ui.button("Annuller").clicked() {
                            self.confirm_delete_emoji = None;
                        }
                    });
                }
            });
        });
        ui.add_space(10.0);
        ui.separator();
        ui.label(egui::RichText::new("Tilføj emoji").color(TEXT).strong());
        hint(ui, "Skriv et navn og stien til en billedfil på computeren. Emojien kan bagefter bruges i beskeder af alle på serveren.");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_emoji_name)
                    .hint_text("Navn (1-32 tegn)")
                    .desired_width(170.0)
                    .char_limit(32),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.new_emoji_path)
                    .hint_text("Sti til billedfil")
                    .desired_width(280.0),
            );
            let name = self.new_emoji_name.trim().to_string();
            let path = self.new_emoji_path.trim().to_string();
            if ui
                .add_enabled(
                    !name.is_empty() && !path.is_empty(),
                    egui::Button::new("Tilføj emoji"),
                )
                .clicked()
            {
                self.error = None;
                self.message = Some("Uploader emoji...".to_string());
                let _ = cmd_tx.send(UiCommand::AddEmoji {
                    name,
                    file_path: path,
                });
            }
        });
    }

    // ------------------------------------------------------------------- Storage
    fn ui_storage(&mut self, ui: &mut egui::Ui, cmd_tx: &UnboundedSender<UiCommand>) {
        ui.heading(egui::RichText::new("Lager").color(TEXT));
        hint(ui, "Her bestemmer du, hvor meget plads filer må bruge, og hvor store filer folk må uploade.");
        if self.ui_loading(ui, "admin.storage") {
            return;
        }
        hint(ui, "Størrelser skrives i bytes, som er den mindste enhed for filstørrelse. 1 MB er ca. 1.000.000 bytes, og 1 GB er ca. 1.000.000.000 bytes. En kvote er en grænse for, hvor meget der må ligge på serveren.");
        for (field, label, kind) in STORAGE_FIELDS {
            match kind {
                0 => {
                    let mut checked = self
                        .storage_form
                        .get(field)
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if ui.checkbox(&mut checked, label).changed() {
                        self.storage_form.insert(field.to_string(), json!(checked));
                    }
                    hint(ui, storage_field_hint(field));
                }
                2 => {
                    let current = self
                        .storage_form
                        .get(field)
                        .and_then(Value::as_str)
                        .unwrap_or("prevent")
                        .to_string();
                    let selected = if current == "delete" {
                        "Slet ældste filer"
                    } else {
                        "Forhindr nye uploads"
                    };
                    ui.horizontal(|ui| {
                        ui.label(label);
                        egui::ComboBox::from_id_salt(format!("storage_{field}"))
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(current == "prevent", "Forhindr nye uploads")
                                    .clicked()
                                {
                                    self.storage_form
                                        .insert(field.to_string(), json!("prevent"));
                                }
                                if ui
                                    .selectable_label(current == "delete", "Slet ældste filer")
                                    .clicked()
                                {
                                    self.storage_form
                                        .insert(field.to_string(), json!("delete"));
                                }
                            });
                    });
                    hint(ui, storage_field_hint(field));
                }
                _ => {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        let buf = self.storage_nums.entry(field.to_string()).or_default();
                        ui.add(egui::TextEdit::singleline(buf).desired_width(150.0));
                    });
                    hint(ui, storage_field_hint(field));
                }
            }
        }
        ui.add_space(8.0);
        if let Some(disk) = self.data.get("admin.storage").and_then(|d| d.get("diskMetrics")) {
            ui.separator();
            ui.label(egui::RichText::new("Diskforbrug").color(TEXT).strong());
            hint(ui, "Viser hvor meget plads hele computerens harddisk har, og hvor meget Sharkord bruger.");
            let total = disk.get("totalSpace").and_then(Value::as_f64).unwrap_or(0.0);
            let used = disk.get("usedSpace").and_then(Value::as_f64).unwrap_or(0.0);
            let free = disk.get("freeSpace").and_then(Value::as_f64).unwrap_or(0.0);
            let sharkord = disk.get("sharkordUsedSpace").and_then(Value::as_f64).unwrap_or(0.0);
            ui.label(format!(
                "Total: {}   ·   Ledig: {}   ·   System brugt: {}   ·   Sharkord: {}",
                fmt_bytes(total),
                fmt_bytes(free),
                fmt_bytes(used),
                fmt_bytes(sharkord)
            ));
        }
        if let Some(plugins) = self.data.get("admin.storage").and_then(|d| d.get("pluginStorage")).and_then(Value::as_array) {
            if !plugins.is_empty() {
                ui.label(egui::RichText::new("Plads brugt af plugins").color(TEXT).strong());
                hint(ui, "Hvor mange filer og hvor meget plads hver tilføjelse (plugin) bruger.");
                for p in plugins {
                    let id = p.get("pluginId").and_then(Value::as_str).unwrap_or("?");
                    let used = p.get("usedSpace").and_then(Value::as_f64).unwrap_or(0.0);
                    let files = p.get("fileCount").and_then(Value::as_i64).unwrap_or(0);
                    ui.label(format!("{id}: {} filer, {}", files, fmt_bytes(used)));
                }
            }
        }
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem lagerindstillinger").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            let mut out = Map::new();
            let mut error = None;
            for (field, _, kind) in STORAGE_FIELDS {
                match kind {
                    0 => {
                        let b = self
                            .storage_form
                            .get(field)
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        out.insert(field.to_string(), json!(b));
                    }
                    2 => {
                        let s = self
                            .storage_form
                            .get(field)
                            .and_then(Value::as_str)
                            .unwrap_or("prevent");
                        out.insert(field.to_string(), json!(s));
                    }
                    _ => {
                        let raw = self
                            .storage_nums
                            .get(field)
                            .map(|s| s.trim().replace(' ', ""))
                            .unwrap_or_default();
                        match raw.parse::<i64>() {
                            Ok(n) if n >= 0 => {
                                out.insert(field.to_string(), json!(n));
                            }
                            _ => {
                                error = Some(format!(
                                    "Ugyldigt tal for '{}': {}",
                                    field, raw
                                ));
                                break;
                            }
                        }
                    }
                }
            }
            if let Some(e) = error {
                self.message = None;
                self.error = Some(e);
            } else {
                self.mutate(
                    cmd_tx,
                    "admin.storage.edit",
                    "others.updateSettings",
                    Some(Value::Object(out)),
                    "Lagerindstillingerne er gemt.",
                );
            }
        }
    }

    // ---------------------------------------------------------------- Rate limits
    fn ui_rate_limits(&mut self, ui: &mut egui::Ui, cmd_tx: &UnboundedSender<UiCommand>) {
        ui.heading(egui::RichText::new("Rate limits (grænser for handlinger)").color(TEXT));
        hint(ui, "Her bestemmer du, hvor ofte en bruger må lave noget, fx sende beskeder eller logge ind. Det beskytter serveren mod spam og ondskab.");
        if self.ui_loading(ui, "admin.ratelimits") {
            return;
        }
        if !self.rl_enabled_in_config {
            ui.colored_label(WARN, "Grænserne er slået fra i serverens opsætning uden for appen. Du kan stadig ændre tallene her.");
        }
        let rl = self.rl_form.clone().unwrap_or_else(|| json!({}));
        let mut enabled = rl.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        if ui.checkbox(&mut enabled, "Aktivér grænser").changed() {
            if let Some(obj) = self.rl_form.as_mut().and_then(Value::as_object_mut) {
                obj.insert("enabled".to_string(), json!(enabled));
            }
        }
        hint(ui, "Slå til for at bruge grænserne. Ellers kan alle lave så mange handlinger, de vil.");
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Fælles grænse").color(TEXT).strong());
        hint(ui, "Hvor mange handlinger en bruger må lave i alt inden for et tidsrum. Første felt er antallet. Andet felt er tiden i millisekunder: 1000 millisekunder er 1 sekund.");
        self.rl_num_row(ui, &rl, "global.maxRequests", &["global", "maxRequests"], "Maks. antal");
        self.rl_num_row(ui, &rl, "global.windowMs", &["global", "windowMs"], "Tid (millisekunder)");
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Grænser for hver ting").color(TEXT).strong());
        hint(ui, "Hver linje har to felter: hvor mange gange noget må ske, og hvor lang tid grænsen gælder i millisekunder (1000 millisekunder = 1 sekund).");
        for (key, label) in RATE_LIMITERS {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).color(MUTED));
                let path_max = ["overrides", key, "maxRequests"];
                let path_win = ["overrides", key, "windowMs"];
                let k_max = format!("overrides.{key}.maxRequests");
                let k_win = format!("overrides.{key}.windowMs");
                if !self.rl_nums.contains_key(&k_max) {
                    let v = get_path(&rl, &path_max);
                    self.rl_nums.insert(k_max.clone(), value_to_display_number(&v));
                }
                if !self.rl_nums.contains_key(&k_win) {
                    let v = get_path(&rl, &path_win);
                    self.rl_nums.insert(k_win.clone(), value_to_display_number(&v));
                }
                let buf = self.rl_nums.entry(k_max).or_default();
                ui.add(egui::TextEdit::singleline(buf).desired_width(64.0).hint_text("maks"));
                let buf = self.rl_nums.entry(k_win).or_default();
                ui.add(egui::TextEdit::singleline(buf).desired_width(82.0).hint_text("ms"));
            });
            hint(ui, rate_limiter_hint(key));
        }
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Blokér login efter for mange fejl").color(TEXT).strong());
        hint(ui, "Låser login i et stykke tid, hvis nogen skriver forkert adgangskode for mange gange. Tider skrives i millisekunder: 1000 millisekunder = 1 sekund.");
        for (key, label) in [
            ("maxFailures", "Maks. forkerte forsøg"),
            ("windowMs", "Tid (millisekunder)"),
            ("blockMs", "Blokering i (millisekunder)"),
            ("maxBlockMs", "Længste blokering (millisekunder)"),
        ] {
            let path = ["loginLockout", key];
            self.rl_num_row(
                ui,
                &rl,
                &format!("loginLockout.{key}"),
                &path,
                label,
            );
            hint(ui, login_lockout_hint(key));
        }
        ui.add_space(10.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Gem grænser").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            let mut out = rl.clone();
            if let Some(obj) = out.as_object_mut() {
                obj.insert("enabled".to_string(), json!(enabled));
            }
            let mut error = None;
            let specs = self.rl_all_paths();
            for (key, path) in specs {
                let raw = self.rl_nums.get(&key).cloned().unwrap_or_default();
                match raw.trim().parse::<i64>() {
                    Ok(n) if n >= 0 => set_path(&mut out, &path, json!(n)),
                    _ => {
                        error = Some(format!("Ugyldigt tal for {key}: {raw}"));
                        break;
                    }
                }
            }
            if let Some(e) = error {
                self.message = None;
                self.error = Some(e);
            } else {
                self.mutate(
                    cmd_tx,
                    "admin.ratelimits.edit",
                    "others.updateRateLimits",
                    Some(out),
                    "Rate limits er gemt.",
                );
            }
        }
    }

    fn rl_all_paths(&self) -> Vec<(String, Vec<&'static str>)> {
        let mut out = vec![
            ("global.maxRequests".to_string(), vec!["global", "maxRequests"]),
            ("global.windowMs".to_string(), vec!["global", "windowMs"]),
        ];
        for (key, _) in RATE_LIMITERS {
            out.push((
                format!("overrides.{key}.maxRequests"),
                vec!["overrides", key, "maxRequests"],
            ));
            out.push((
                format!("overrides.{key}.windowMs"),
                vec!["overrides", key, "windowMs"],
            ));
        }
        for key in ["maxFailures", "windowMs", "blockMs", "maxBlockMs"] {
            out.push((format!("loginLockout.{key}"), vec!["loginLockout", key]));
        }
        out
    }

    fn rl_num_row(
        &mut self,
        ui: &mut egui::Ui,
        rl: &Value,
        key: &str,
        path: &[&'static str],
        label: &str,
    ) {
        if !self.rl_nums.contains_key(key) {
            let v = get_path(rl, path);
            self.rl_nums
                .insert(key.to_string(), value_to_display_number(&v));
        }
        ui.horizontal(|ui| {
            ui.label(label);
            let buf = self.rl_nums.entry(key.to_string()).or_default();
            ui.add(egui::TextEdit::singleline(buf).desired_width(120.0));
        });
    }

    // --------------------------------------------------------------------- Users
    fn ui_users(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        base_url: &str,
        cmd_tx: &UnboundedSender<UiCommand>,
        images: &mut ImageCache,
    ) {
        ui.heading(egui::RichText::new("Brugere").color(TEXT));
        hint(ui, "Vælg en bruger til venstre for at se oplysninger, roller, sessioner og handlinger som ban eller slet.");
        if self.ui_loading(ui, "admin.users") {
            return;
        }
        let all_users = self
            .data
            .get("admin.users")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // Never show the deleted-user placeholder.
        let users: Vec<Value> = all_users
            .into_iter()
            .filter(|u| {
                u.get("name")
                    .and_then(Value::as_str)
                    .map(|n| n != sharkord_core::model::DELETED_USER_NAME)
                    .unwrap_or(true)
            })
            .collect();
        let roles_source: Vec<Value> = self
            .data
            .get("admin.roles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| state.roles.clone());
        let role_name = |id: i64| -> String {
            roles_source
                .iter()
                .find(|r| r.get("id").and_then(Value::as_i64) == Some(id))
                .and_then(|r| r.get("name").and_then(Value::as_str))
                .unwrap_or("?")
                .to_string()
        };
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(260.0);
                egui::ScrollArea::vertical()
                    .id_salt("admin_users_list")
                    .max_height(430.0)
                    .show(ui, |ui| {
                        for u in &users {
                            let id = u.get("id").and_then(Value::as_i64).unwrap_or(0);
                            let name = u.get("name").and_then(Value::as_str).unwrap_or("");
                            let banned = u.get("banned").and_then(Value::as_bool).unwrap_or(false);
                            let roles: Vec<String> = u
                                .get("roleIds")
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(Value::as_i64)
                                        .map(role_name)
                                        .collect()
                                })
                                .unwrap_or_default();
                            let status = state
                                .users
                                .iter()
                                .find(|x| x.id == id)
                                .map(|x| if x.is_online() { "online" } else { "offline" })
                                .unwrap_or("offline");
                            let label = format!(
                                "{}{}  [{status}]{}",
                                name,
                                if id == state.own_user_id { " (dig)" } else { "" },
                                if banned { " (bannet)" } else { "" }
                            );
                            let avatar_user = state.users.iter().find(|x| x.id == id);
                            let avatar_tex = avatar_user
                                .and_then(|x| images::user_avatar_url(base_url, x))
                                .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
                            let avatar_name = avatar_user
                                .map(|x| x.name.as_str())
                                .unwrap_or(name);
                            let avatar_color = crate::app::user_color(
                                id,
                                avatar_user.and_then(|x| x.profile_color.as_deref()),
                            );
                            let avatar_online = avatar_user
                                .map(|x| x.is_online())
                                .unwrap_or(false);
                            ui.horizontal(|ui| {
                                let (avatar_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(20.0, 20.0),
                                    egui::Sense::hover(),
                                );
                                images::paint_avatar(
                                    ui.painter(),
                                    avatar_rect.center(),
                                    10.0,
                                    avatar_name,
                                    avatar_color,
                                    avatar_online,
                                    false,
                                    avatar_tex,
                                    BG,
                                );
                                if ui
                                    .selectable_label(
                                        self.selected_user == Some(id),
                                        egui::RichText::new(label).size(13.0),
                                    )
                                    .on_hover_text(roles.join(", "))
                                    .clicked()
                                {
                                    self.selected_user = Some(id);
                                    self.user_sessions = None;
                                    self.sessions_for = None;
                                    self.confirm_delete_user = false;
                                    self.user_reason.clear();
                                    self.user_wipe = false;
                                }
                            });
                        }
                    });
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_min_width(420.0);
                let Some(selected) = self.selected_user else {
                    ui.weak("Vælg en bruger.");
                    return;
                };
                let Some(user) = users
                    .iter()
                    .find(|u| u.get("id").and_then(Value::as_i64) == Some(selected))
                    .cloned()
                else {
                    self.selected_user = None;
                    return;
                };
                let name = user.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let banned = user.get("banned").and_then(Value::as_bool).unwrap_or(false);
                let is_self = selected == state.own_user_id;
                let selected_tex = state
                    .users
                    .iter()
                    .find(|x| x.id == selected)
                    .and_then(|x| images::user_avatar_url(base_url, x))
                    .and_then(|url| images.texture(ui.ctx(), cmd_tx, &url));
                ui.horizontal(|ui| {
                    if let Some(tex) = selected_tex {
                        ui.add(
                            egui::Image::new(egui::load::SizedTexture::new(
                                tex,
                                egui::vec2(48.0, 48.0),
                            ))
                            .fit_to_exact_size(egui::vec2(48.0, 48.0)),
                        );
                    }
                    ui.label(egui::RichText::new(&name).color(TEXT).size(15.0).strong());
                });
                if let Some(bio) = user.get("bio").and_then(Value::as_str).filter(|b| !b.is_empty()) {
                    ui.label(egui::RichText::new(bio).color(MUTED));
                }
                if let Some(reason) = user.get("banReason").and_then(Value::as_str).filter(|r| !r.is_empty()) {
                    ui.colored_label(RED, format!("Ban-årsag: {reason}"));
                }
                ui.label(
                    egui::RichText::new(format!(
                        "Oprettet: {}   ·   Sidste login: {}   ·   Sessioner: {}",
                        fmt_ms(user.get("createdAt").and_then(Value::as_i64)),
                        fmt_ms(user.get("lastLoginAt").and_then(Value::as_i64)),
                        user.get("sessionCount").and_then(Value::as_i64).unwrap_or(0)
                    ))
                    .color(MUTED)
                    .size(11.5),
                );
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Roller").color(TEXT).strong());
                hint(ui, "Slå til for at give brugeren rollen, og slå fra for at fjerne den. Rollen bestemmer, hvad brugeren må.");
                let user_roles: Vec<i64> = user
                    .get("roleIds")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                for role in &roles_source {
                    let rid = role.get("id").and_then(Value::as_i64).unwrap_or(0);
                    let rname = role.get("name").and_then(Value::as_str).unwrap_or("");
                    let mut has = user_roles.contains(&rid);
                    let resp = ui.add(egui::Checkbox::new(&mut has, format!("{rname} (#{rid})")));
                    if resp.changed() {
                        let (path, ok) = if has {
                            ("users.addRole", "Rollen er tilføjet.")
                        } else {
                            ("users.removeRole", "Rollen er fjernet.")
                        };
                        self.mutate(
                            cmd_tx,
                            "admin.users.edit",
                            path,
                            Some(json!({ "userId": selected, "roleId": rid })),
                            ok,
                        );
                    }
                }
                ui.add_space(8.0);
                ui.separator();
                ui.label(egui::RichText::new("Moderation").color(TEXT).strong());
                hint(ui, "Her kan du sparke, banne eller slette brugeren, og se hvilke enheder brugeren er logget ind fra.");
                ui.horizontal(|ui| {
                    ui.label("Årsag");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.user_reason)
                            .desired_width(280.0)
                            .hint_text("Valgfri årsag"),
                    );
                });
                hint(ui, "Årsagen er valgfri. Den vises i loggen og kan hjælpe andre administratorer.");
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!is_self, egui::Button::new("Kick"))
                        .on_hover_text("Smider brugeren ud af serveren, men de kan komme ind igen.")
                        .clicked()
                    {
                        let reason = self.user_reason.trim();
                        let mut input = json!({ "userId": selected });
                        if !reason.is_empty() {
                            input["reason"] = json!(reason);
                        }
                        self.mutate(cmd_tx, "admin.users.edit", "users.kick", Some(input), "Brugeren er kicket.");
                    }
                    if banned {
                        if ui
                            .add_enabled(!is_self, egui::Button::new("Ophæv ban"))
                            .on_hover_text("Lukker brugeren ind igen.")
                            .clicked()
                        {
                            self.mutate(
                                cmd_tx,
                                "admin.users.edit",
                                "users.unban",
                                Some(json!({ "userId": selected })),
                                "Banningen er ophævet.",
                            );
                        }
                    } else if ui
                        .add_enabled(!is_self, egui::Button::new("Ban"))
                        .on_hover_text("Lukker brugeren ude, så de ikke kan komme ind igen.")
                        .clicked()
                    {
                        let reason = self.user_reason.trim();
                        let mut input = json!({ "userId": selected });
                        if !reason.is_empty() {
                            input["reason"] = json!(reason);
                        }
                        self.mutate(cmd_tx, "admin.users.edit", "users.ban", Some(input), "Brugeren er bannet.");
                    }
                    if ui
                        .add_enabled(!is_self, egui::Button::new("Hent sessioner"))
                        .on_hover_text("Viser hvilke enheder brugeren er logget ind fra.")
                        .clicked()
                    {
                        self.user_sessions = None;
                        self.sessions_for = Some(selected);
                        self.sessions_loading = true;
                        self.query(
                            cmd_tx,
                            "admin.usersessions",
                            "users.getSessions",
                            Some(json!({ "userId": selected })),
                        );
                    }
                });
                if self.sessions_for == Some(selected) {
                    if self.sessions_loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Henter sessioner...");
                        });
                    } else if let Some(sessions) = self.user_sessions.clone() {
                        if sessions.is_empty() {
                            ui.weak("Ingen aktive sessioner.");
                        }
                        for s in &sessions {
                            let sid = s.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            let device = s
                                .get("device")
                                .or_else(|| s.get("browser"))
                                .and_then(Value::as_str)
                                .unwrap_or("Ukendt enhed");
                            let ip = s.get("ip").and_then(Value::as_str).unwrap_or("");
                            let current = s.get("current").and_then(Value::as_bool).unwrap_or(false);
                            ui.horizontal(|ui| {
                                ui.label(format!(
                                    "{device} {ip}{}",
                                    if current { " (denne)" } else { "" }
                                ));
                                if ui.button("Afbryd").on_hover_text("Logger brugeren ud på den enhed.").clicked() {
                                    let mut input = json!({ "userId": selected, "sessionId": sid });
                                    let reason = self.user_reason.trim();
                                    if !reason.is_empty() {
                                        input["reason"] = json!(reason);
                                    }
                                    self.mutate(
                                        cmd_tx,
                                        "admin.usersessions.edit",
                                        "users.disconnectSession",
                                        Some(input),
                                        "Sessionen er afbrudt.",
                                    );
                                }
                            });
                        }
                    }
                }
                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !is_self,
                            egui::Button::new(
                                egui::RichText::new("Slet bruger").color(WHITE),
                            )
                            .fill(RED),
                        )
                        .on_hover_text("Sletter brugerens konto permanent.")
                        .clicked()
                    {
                        self.confirm_delete_user = true;
                    }
                    if ui
                        .checkbox(&mut self.user_wipe, "Slet også alle brugerens beskeder og filer (wipe)")
                        .on_hover_text("Sletter alt brugeren har skrevet og uploadet. Ellers vises beskeder som 'Slettet bruger'.")
                        .changed()
                    {
                        if self.confirm_delete_user {
                            // keep state
                        }
                    }
                });
                if self.confirm_delete_user {
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            WARN,
                            if self.user_wipe {
                                "Slet brugeren og alt indhold permanent?"
                            } else {
                                "Slet brugeren? Beskeder flyttes til 'Slettet bruger'."
                            },
                        );
                        if ui.button("Ja, slet").clicked() {
                            self.confirm_delete_user = false;
                            self.mutate(
                                cmd_tx,
                                "admin.users.edit",
                                "users.delete",
                                Some(json!({ "userId": selected, "wipe": self.user_wipe })),
                                "Brugeren er slettet.",
                            );
                            self.selected_user = None;
                        }
                        if ui.button("Annuller").clicked() {
                            self.confirm_delete_user = false;
                        }
                    });
                }
            });
        });
    }

    // ------------------------------------------------------------------- Invites
    fn ui_invites(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        base_url: &str,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        ui.heading(egui::RichText::new("Invites (invitationer)").color(TEXT));
        hint(ui, "En invitation er et link, som nye personer kan bruge for at komme ind på serveren. Du kan bestemme, hvor mange der må bruge det, og hvornår det udløber.");
        if self.ui_loading(ui, "admin.invites") {
            return;
        }
        let invites = self
            .data
            .get("admin.invites")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let roles_source: Vec<Value> = self
            .data
            .get("admin.roles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| state.roles.clone());
        if invites.is_empty() {
            ui.weak("Ingen invites endnu.");
        }
        let now = chrono::Utc::now().timestamp_millis();
        for inv in &invites {
            let id = inv.get("id").and_then(Value::as_i64).unwrap_or(0);
            let code = inv.get("code").and_then(Value::as_str).unwrap_or("");
            let uses = inv.get("uses").and_then(Value::as_i64).unwrap_or(0);
            let max_uses = inv.get("maxUses").and_then(Value::as_i64).unwrap_or(0);
            let expires = inv.get("expiresAt").and_then(Value::as_i64);
            let role = inv
                .get("role")
                .and_then(|r| r.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("Standardrolle");
            let creator = inv
                .get("creator")
                .and_then(|c| c.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("?");
            let expired = expires.is_some_and(|e| e < now);
            let maxed = max_uses > 0 && uses >= max_uses;
            let status = if expired {
                "udløbet"
            } else if maxed {
                "brugt op"
            } else {
                "aktiv"
            };
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(code).monospace().color(TEXT));
                if ui.small_button("Kopiér link").on_hover_text("Kopierer invitationslinket, så du kan sende det til en anden.").clicked() {
                    let link = format!("{}/?invite={code}", base_url.trim_end_matches('/'));
                    ui.ctx().copy_text(link);
                }
                ui.label(
                    egui::RichText::new(format!(
                        "rolle: {role} · oprettet af {creator} · {uses}/{} · {status}",
                        if max_uses == 0 { "∞".to_string() } else { max_uses.to_string() }
                    ))
                    .color(if expired || maxed { RED } else { MUTED })
                    .size(12.0),
                );
                if ui.small_button("Slet").on_hover_text("Sletter invitationen, så linket ikke længere virker.").clicked() {
                    self.confirm_delete_invite = Some(id);
                }
            });
            if self.confirm_delete_invite == Some(id) {
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.colored_label(WARN, "Slet invite?");
                    if ui.button("Ja, slet").clicked() {
                        self.confirm_delete_invite = None;
                        self.mutate(
                            cmd_tx,
                            "admin.invites.edit",
                            "invites.delete",
                            Some(json!({ "inviteId": id })),
                            "Inviten er slettet.",
                        );
                    }
                    if ui.button("Annuller").clicked() {
                        self.confirm_delete_invite = None;
                    }
                });
            }
        }
        ui.add_space(10.0);
        ui.separator();
        ui.label(egui::RichText::new("Opret invite").color(TEXT).strong());
        hint(ui, "Udfyld felterne for at lave en invitation. Maks. brug er, hvor mange gange linket må bruges (0 = så mange som helst). Udløber om er antal dage, til linket holder op med at virke. Egen kode er et valgfrit navn til linket (4 til 64 tegn). Rollen er den rolle, nye brugere får.");
        egui::Grid::new("invite_create_grid")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label("Maks. brug (0 = ubegrænset)");
                ui.add(
                    egui::TextEdit::singleline(&mut self.invite_max_uses)
                        .desired_width(120.0)
                        .hint_text("0"),
                );
                ui.end_row();
                ui.label("Udløber om (dage, tom = aldrig)");
                // Hint for every field is shown above the grid.
                ui.add(
                    egui::TextEdit::singleline(&mut self.invite_days)
                        .desired_width(120.0)
                        .hint_text("aldrig"),
                );
                ui.end_row();
                ui.label("Egen kode (valgfri, 4-64 tegn)");
                ui.add(
                    egui::TextEdit::singleline(&mut self.invite_code)
                        .desired_width(220.0)
                        .char_limit(64),
                );
                ui.end_row();
                ui.label("Rolle");
                let current = self
                    .invite_role
                    .and_then(|rid| {
                        roles_source
                            .iter()
                            .find(|r| r.get("id").and_then(Value::as_i64) == Some(rid))
                            .and_then(|r| r.get("name").and_then(Value::as_str))
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "Standardrolle".to_string());
                egui::ComboBox::from_id_salt("invite_role")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.invite_role, None, "Standardrolle");
                        for role in &roles_source {
                            let rid = role.get("id").and_then(Value::as_i64).unwrap_or(0);
                            let rname = role.get("name").and_then(Value::as_str).unwrap_or("");
                            ui.selectable_value(&mut self.invite_role, Some(rid), rname);
                        }
                    });
                ui.end_row();
            });
        ui.add_space(6.0);
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Opret invite").color(WHITE).strong())
                    .fill(BLURPLE),
            )
            .clicked()
        {
            let max_raw = self.invite_max_uses.trim();
            let max_uses = if max_raw.is_empty() {
                0
            } else {
                match max_raw.parse::<i64>() {
                    Ok(n) if (0..=100).contains(&n) => n,
                    _ => {
                        self.message = None;
                        self.error = Some("Maks. brug skal være mellem 0 og 100.".to_string());
                        return;
                    }
                }
            };
            let expires_at = {
                let d = self.invite_days.trim();
                if d.is_empty() {
                    Value::Null
                } else {
                    match d.parse::<i64>() {
                        Ok(days) if days >= 1 => {
                            json!(now + days * 24 * 60 * 60 * 1000)
                        }
                        _ => {
                            self.message = None;
                            self.error = Some("Udløb skal være et helt antal dage (>= 1).".to_string());
                            return;
                        }
                    }
                }
            };
            let mut input = Map::new();
            input.insert("maxUses".to_string(), json!(max_uses));
            input.insert("expiresAt".to_string(), expires_at);
            let code = self.invite_code.trim();
            if !code.is_empty() {
                if code.len() < 4 {
                    self.message = None;
                    self.error = Some("Egen kode skal være mindst 4 tegn.".to_string());
                    return;
                }
                input.insert("code".to_string(), json!(code));
            }
            if let Some(rid) = self.invite_role {
                input.insert("roleId".to_string(), json!(rid));
            }
            self.invite_max_uses.clear();
            self.invite_days.clear();
            self.invite_code.clear();
            self.mutate(
                cmd_tx,
                "admin.invites.edit",
                "invites.add",
                Some(Value::Object(input)),
                "Inviten er oprettet.",
            );
        }
    }

    // ------------------------------------------------------------------ Updates
    fn ui_updates(&mut self, ui: &mut egui::Ui, cmd_tx: &UnboundedSender<UiCommand>) {
        ui.heading(egui::RichText::new("Opdateringer").color(TEXT));
        hint(ui, "Her kan du se om serveren har en ny version, og starte opdateringen hvis serveren selv kan opdatere.");
        if self.ui_loading(ui, "admin.update") {
            return;
        }
        let info = self.data.get("admin.update").cloned().unwrap_or_default();
        let current = info.get("currentVersion").and_then(Value::as_str).unwrap_or("?");
        let latest = info.get("latestVersion").and_then(Value::as_str).unwrap_or("?");
        let has_update = info.get("hasUpdate").and_then(Value::as_bool).unwrap_or(false);
        let can_update = info.get("canUpdate").and_then(Value::as_bool).unwrap_or(false);
        hint(ui, "Nuværende version er den udgave, serveren kører nu. Nyeste version er den nyeste udgave, der findes.");
        ui.label(format!("Nuværende version: {current}"));
        ui.label(format!("Nyeste version: {latest}"));
        ui.colored_label(
            if has_update { WARN } else { GREEN },
            if has_update {
                "En ny version er tilgængelig."
            } else {
                "Serveren er opdateret."
            },
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Tjek igen").on_hover_text("Spørg serveren, om der er en ny version.").clicked() {
                self.data.remove("admin.update");
                self.query(cmd_tx, "admin.update", "others.getUpdate", None);
            }
            if has_update {
                if ui
                    .add_enabled(can_update, egui::Button::new("Opdater server"))
                    .on_disabled_hover_text("Serveren kan ikke opdatere sig selv i denne opsætning.")
                    .on_hover_text("Installerer den nye version. Serveren genstarter bagefter.")
                    .clicked()
                {
                    self.confirm_update = true;
                }
            }
        });
        if self.confirm_update {
            ui.horizontal(|ui| {
                ui.colored_label(WARN, "Opdater serveren nu? Serveren genstarter.");
                if ui.button("Ja, opdater").clicked() {
                    self.confirm_update = false;
                    self.mutate(
                        cmd_tx,
                        "admin.update.edit",
                        "others.updateServer",
                        None,
                        "Opdateringen er startet.",
                    );
                }
                if ui.button("Annuller").clicked() {
                    self.confirm_update = false;
                }
            });
        }
    }

    // ------------------------------------------------------------------ Metrics
    fn ui_metrics(&mut self, ui: &mut egui::Ui, cmd_tx: &UnboundedSender<UiCommand>) {
        ui.heading(egui::RichText::new("Metrics (statistik)").color(TEXT));
        hint(ui, "Tal om hvordan serveren klarer sig i det valgte tidsrum, fx hvor hårdt computeren arbejder, og hvor mange der er online. Kræver at statistik er slået til under Generelt.");
        ui.horizontal(|ui| {
            ui.label("Tidsrum");
            let old_range = self.metrics_range.clone();
            egui::ComboBox::from_id_salt("metrics_range")
                .selected_text(metric_range_label(&self.metrics_range))
                .show_ui(ui, |ui| {
                    for r in METRIC_RANGES {
                        ui.selectable_value(
                            &mut self.metrics_range,
                            r.to_string(),
                            metric_range_label(r),
                        );
                    }
                });
            // The dropdown chooses the time range that the numbers below cover.
            if self.metrics_range != old_range {
                self.data.remove("admin.metrics");
                self.loading.remove("admin.metrics");
                let range = self.metrics_range.clone();
                self.query(
                    cmd_tx,
                    "admin.metrics",
                    "others.getMetrics",
                    Some(json!({ "range": range })),
                );
            }
        });
        if self.ui_loading(ui, "admin.metrics") {
            return;
        }
        let data = self.data.get("admin.metrics").cloned().unwrap_or_default();
        if !data.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
            ui.colored_label(WARN, "Metrics er deaktiveret i serverindstillingerne.");
            return;
        }
        let samples = data
            .get("samples")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if samples.is_empty() {
            ui.weak("Ingen målinger i dette tidsrum.");
            return;
        }
        let latest = samples.last().cloned().unwrap_or_default();
        ui.label(format!("{} målinger", samples.len()));
        hint(ui, "Her kan du se, hvor hårdt serveren arbejder. 'Serverens program' og 'Hele computeren' viser brug af regnekraft og hukommelse. Lyd- og videodelen viser, hvor mange der sender og modtager lyd eller video. Forsinkelse viser, hvor hurtigt serveren svarer – lavere er bedre.");
        let f = |key: &str| latest.get(key).and_then(Value::as_f64);
        let i = |key: &str| latest.get(key).and_then(Value::as_i64);
        egui::Grid::new("metrics_grid")
            .num_columns(4)
            .spacing([18.0, 6.0])
            .show(ui, |ui| {
                ui.label("Serverens program");
                ui.label(format!("{:.1} %", f("cpu").unwrap_or(0.0)));
                ui.label("Hukommelse");
                ui.label(fmt_bytes(f("memory").unwrap_or(0.0)));
                ui.end_row();
                ui.label("Hele computeren");
                ui.label(format!("{:.1} %", f("systemCpu").unwrap_or(0.0)));
                ui.label("Systemhukommelse");
                ui.label(format!(
                    "{} / {}",
                    fmt_bytes(f("systemMemoryUsed").unwrap_or(0.0)),
                    fmt_bytes(f("systemMemoryTotal").unwrap_or(0.0))
                ));
                ui.end_row();
                ui.label("Online brugere");
                ui.label(i("onlineUsers").unwrap_or(0).to_string());
                ui.label("I stemme");
                ui.label(i("voiceUsers").unwrap_or(0).to_string());
                ui.end_row();
                ui.label("Sender lyd/video");
                ui.label(i("voiceProducers").unwrap_or(0).to_string());
                ui.label("Modtager lyd/video");
                ui.label(i("voiceConsumers").unwrap_or(0).to_string());
                ui.end_row();
                ui.label("Lyd- og videodel");
                ui.label(f("workerCpu").map(|v| format!("{v:.1} %")).unwrap_or_else(|| "–".into()));
                ui.label("Lyd- og videohukommelse");
                ui.label(f("workerMemory").map(fmt_bytes).unwrap_or_else(|| "–".into()));
                ui.end_row();
                ui.label("Forsinkelse (ms)");
                ui.label(format!("{:.1} ms", f("eventLoopLag").unwrap_or(0.0)));
                ui.label("Lyd ind/ud");
                ui.label(format!(
                    "{:.1} / {:.1}",
                    f("voiceRx").unwrap_or(0.0),
                    f("voiceTx").unwrap_or(0.0)
                ));
                ui.end_row();
            });
        hint(ui, "Grafen viser, hvordan brugen af serverens program har ændret sig i det valgte tidsrum.");
        // Simple sparkline of CPU across the samples.
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width().min(640.0), 120.0),
            egui::Sense::hover(),
        );
        let painter = ui.painter();
        painter.rect_filled(rect, 4.0, SIDEBAR);
        let values: Vec<f64> = samples
            .iter()
            .filter_map(|s| s.get("cpu").and_then(Value::as_f64))
            .collect();
        if values.len() >= 2 {
            let max = values.iter().cloned().fold(1.0_f64, f64::max);
            let step = rect.width() / (values.len() - 1) as f32;
            let pts: Vec<egui::Pos2> = values
                .iter()
                .enumerate()
                .map(|(idx, v)| {
                    egui::pos2(
                        rect.left() + idx as f32 * step,
                        rect.bottom() - ((*v / max).clamp(0.0, 1.0) as f32) * (rect.height() - 8.0) - 4.0,
                    )
                })
                .collect();
            painter.add(egui::Shape::line(pts, egui::Stroke::new(1.5, BLURPLE)));
            painter.text(
                egui::pos2(rect.left() + 6.0, rect.top() + 10.0),
                egui::Align2::LEFT_TOP,
                format!("CPU (maks {max:.1} %)"),
                egui::FontId::proportional(11.0),
                MUTED,
            );
        }
    }

    // ------------------------------------------------------------------ Plugins
    fn ui_plugins(
        &mut self,
        ui: &mut egui::Ui,
        cmd_tx: &UnboundedSender<UiCommand>,
        base_url: &str,
        images: &mut ImageCache,
    ) {
        ui.heading(egui::RichText::new("Plugins (tilføjelser)").color(TEXT));
        hint(ui, "En plugin er et ekstra program, der giver serveren nye funktioner. Installerede er dem, serveren allerede har. Markedspladsen er en liste over tilføjelser, du kan hente.");
        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.plugins_subtab == 0, "Installerede")
                .on_hover_text("Tilføjelser, som allerede er på serveren.")
                .clicked()
            {
                self.plugins_subtab = 0;
            }
            if ui
                .selectable_label(self.plugins_subtab == 1, "Markedsplads")
                .on_hover_text("Liste over tilføjelser, du kan installere.")
                .clicked()
            {
                self.plugins_subtab = 1;
            }
        });
        ui.separator();
        let plugins = self
            .data
            .get("admin.plugins")
            .and_then(|d| d.get("plugins"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if self.plugins_subtab == 0 {
            if self.ui_loading(ui, "admin.plugins") {
                return;
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.plugin_search)
                        .hint_text("Søg installerede plugins...")
                        .desired_width(260.0),
                );
                if ui.button("Opdater").on_hover_text("Henter listen over installerede tilføjelser igen.").clicked() {
                    self.data.remove("admin.plugins");
                    self.loading.remove("admin.plugins");
                    self.query(cmd_tx, "admin.plugins", "plugins.get", None);
                }
            });
            hint(ui, "Skriv et navn for at finde en installeret tilføjelse.");
            let query = self.plugin_search.trim().to_lowercase();
            let filtered: Vec<Value> = plugins
                .iter()
                .filter(|p| {
                    if query.is_empty() {
                        return true;
                    }
                    ["id", "name", "author", "description"]
                        .iter()
                        .filter_map(|k| p.get(*k).and_then(Value::as_str))
                        .any(|v| v.to_lowercase().contains(&query))
                })
                .cloned()
                .collect();
            if filtered.is_empty() {
                ui.weak(if plugins.is_empty() {
                    "Ingen plugins installeret."
                } else {
                    "Ingen plugins matcher søgningen."
                });
            }
            for p in &filtered {
                let id = p.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let name = p.get("name").and_then(Value::as_str).unwrap_or(&id).to_string();
                let version = p.get("version").and_then(Value::as_str).unwrap_or("");
                let author = p.get("author").and_then(Value::as_str).unwrap_or("");
                let description = p.get("description").and_then(Value::as_str).unwrap_or("");
                let load_error = p.get("loadError").and_then(Value::as_str);
                let logo_url = p
                    .get("logo")
                    .and_then(Value::as_str)
                    .filter(|u| u.starts_with("http"));
                let logo_tex = logo_url.and_then(|u| images.texture(ui.ctx(), cmd_tx, u));
                let mut enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                egui::Frame::none()
                    .fill(SIDEBAR)
                    .stroke(egui::Stroke::new(1.0, BORDER))
                    .rounding(6.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(tex) = logo_tex {
                                ui.add(
                                    egui::Image::new(egui::load::SizedTexture::new(
                                        tex,
                                        egui::vec2(36.0, 36.0),
                                    ))
                                    .fit_to_exact_size(egui::vec2(36.0, 36.0)),
                                );
                            }
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(&name).color(TEXT).strong());
                                    if !version.is_empty() {
                                        ui.weak(format!("v{version}"));
                                    }
                                    if !author.is_empty() {
                                        ui.weak(format!("af {author}"));
                                    }
                                });
                                if let Some(err) = load_error {
                                    ui.colored_label(RED, format!("Kunne ikke indlæse: {err}"));
                                } else if !description.is_empty() {
                                    ui.label(
                                        egui::RichText::new(description).color(MUTED).size(12.0),
                                    );
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Fjern").on_hover_text("Fjerner tilføjelsen permanent fra serveren.").clicked() {
                                    self.confirm_remove_plugin = Some(id.clone());
                                }
                            });
                        });
                        if ui.checkbox(&mut enabled, "Aktivér plugin").on_hover_text("Slå til for at bruge tilføjelsen, slå fra for at stoppe den.").changed() {
                            self.mutate(
                                cmd_tx,
                                "admin.plugins.edit",
                                "plugins.toggle",
                                Some(json!({ "pluginId": id, "enabled": enabled })),
                                if enabled {
                                    "Pluginet er aktiveret."
                                } else {
                                    "Pluginet er deaktiveret."
                                },
                            );
                        }
                        if self.confirm_remove_plugin.as_deref() == Some(id.as_str()) {
                            ui.horizontal(|ui| {
                                ui.colored_label(WARN, "Fjern plugin permanent?");
                                if ui.button("Ja, fjern").clicked() {
                                    self.confirm_remove_plugin = None;
                                    self.mutate(
                                        cmd_tx,
                                        "admin.plugins.edit",
                                        "plugins.remove",
                                        Some(json!({ "pluginId": id })),
                                        "Pluginet er fjernet.",
                                    );
                                }
                                if ui.button("Annuller").clicked() {
                                    self.confirm_remove_plugin = None;
                                }
                            });
                        }
                    });
                ui.add_space(4.0);
            }
            ui.add_space(8.0);
            ui.separator();
            ui.label(egui::RichText::new("Installér plugin").color(TEXT).strong());
            hint(ui, "Skriv tilføjelsens korte navn (ID) og version for at hente den fra Sharkords liste. Du kan finde dem på Markedsplads.");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.plugin_install_id)
                        .hint_text("Tilføjelsens korte navn (ID)")
                        .desired_width(180.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.plugin_install_version)
                        .hint_text("Version")
                        .desired_width(100.0),
                );
                let pid = self.plugin_install_id.trim().to_string();
                let ver = self.plugin_install_version.trim().to_string();
                if ui
                    .add_enabled(
                        !pid.is_empty() && !ver.is_empty(),
                        egui::Button::new("Installér"),
                    )
                    .clicked()
                {
                    self.mutate(
                        cmd_tx,
                        "admin.plugins.edit",
                        "plugins.install",
                        Some(json!({ "pluginId": pid, "version": ver })),
                        "Pluginet er installeret.",
                    );
                }
            });
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Upload plugin-arkiv").color(TEXT).strong());
            hint(ui, "Har du en tilføjelse som en pakkefil på computeren, kan du uploade den her. Skriv stien til filen.");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.plugin_upload_path)
                        .hint_text("Sti til plugin-arkiv (.tar / .tar.gz / .tgz)")
                        .desired_width(360.0),
                );
                let path = self.plugin_upload_path.trim().to_string();
                if ui
                    .add_enabled(!path.is_empty(), egui::Button::new("Upload"))
                    .clicked()
                {
                    self.error = None;
                    self.message = Some("Uploader plugin...".to_string());
                    let _ = cmd_tx.send(UiCommand::UploadPlugin { file_path: path });
                }
            });
            ui.label(
                egui::RichText::new(
                    "Nogle tilføjelser har deres egen skærm, som kun vises i browserudgaven. Kommandoer og indstillinger virker stadig her.",
                )
                .color(MUTED)
                .size(11.5),
            );
        } else {
            if self.marketplace_entries.is_none()
                && !self.marketplace_loading
                && self.marketplace_error.is_none()
            {
                self.marketplace_loading = true;
                let _ = cmd_tx.send(UiCommand::FetchUrl {
                    key: "marketplace".to_string(),
                    url: MARKETPLACE_URL.to_string(),
                });
            }
            hint(ui, "Her kan du finde tilføjelser fra Sharkords liste og installere dem med ét klik.");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.marketplace_search)
                        .hint_text("Søg i markedspladsen...")
                        .desired_width(260.0),
                );
                if ui.button("Opdater").on_hover_text("Henter listen over tilgængelige tilføjelser igen.").clicked() {
                    self.marketplace_entries = None;
                    self.marketplace_error = None;
                    self.marketplace_loading = true;
                    let _ = cmd_tx.send(UiCommand::FetchUrl {
                        key: "marketplace".to_string(),
                        url: MARKETPLACE_URL.to_string(),
                    });
                }
                if self.marketplace_loading {
                    ui.spinner();
                }
            });
            if let Some(err) = self.marketplace_error.clone() {
                ui.colored_label(WARN, format!("Kunne ikke hente markedspladsen: {err}"));
            }
            let entries = self.marketplace_entries.clone().unwrap_or_default();
            let query = self.marketplace_search.trim().to_lowercase();
            let filtered: Vec<Value> = entries
                .iter()
                .filter(|entry| {
                    if query.is_empty() {
                        return true;
                    }
                    let Some(plugin) = entry.get("plugin") else {
                        return false;
                    };
                    let mut hay = String::new();
                    for key in ["id", "name", "description", "author"] {
                        if let Some(v) = plugin.get(key).and_then(Value::as_str) {
                            hay.push_str(v);
                            hay.push(' ');
                        }
                    }
                    for key in ["tags", "categories"] {
                        if let Some(arr) = plugin.get(key).and_then(Value::as_array) {
                            for v in arr {
                                if let Some(v) = v.as_str() {
                                    hay.push_str(v);
                                    hay.push(' ');
                                }
                            }
                        }
                    }
                    hay.to_lowercase().contains(&query)
                })
                .cloned()
                .collect();
            if !self.marketplace_loading
                && self.marketplace_error.is_none()
                && self.marketplace_entries.is_some()
                && filtered.is_empty()
            {
                ui.weak("Ingen plugins matcher søgningen.");
            }
            let mut install_action: Option<(String, String, bool)> = None;
            for entry in &filtered {
                let Some(plugin) = entry.get("plugin") else {
                    continue;
                };
                let id = plugin.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let name = plugin
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_string();
                let description = plugin
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let author = plugin.get("author").and_then(Value::as_str).unwrap_or("");
                let verified = plugin
                    .get("verified")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let logo_url = plugin
                    .get("logo")
                    .and_then(Value::as_str)
                    .filter(|u| u.starts_with("http"));
                let logo_tex = logo_url.and_then(|u| images.texture(ui.ctx(), cmd_tx, u));
                let versions = entry
                    .get("versions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let latest = versions
                    .iter()
                    .filter_map(|v| v.get("version").and_then(Value::as_str))
                    .max_by(|a, b| version_parts(a).cmp(&version_parts(b)))
                    .unwrap_or("")
                    .to_string();
                let installed = plugins
                    .iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str()))
                    .and_then(|p| p.get("version").and_then(Value::as_str))
                    .map(|v| v.to_string());
                let tags: Vec<String> = plugin
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                egui::Frame::none()
                    .fill(SIDEBAR)
                    .stroke(egui::Stroke::new(1.0, BORDER))
                    .rounding(6.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            if let Some(tex) = logo_tex {
                                ui.add(
                                    egui::Image::new(egui::load::SizedTexture::new(
                                        tex,
                                        egui::vec2(44.0, 44.0),
                                    ))
                                    .fit_to_exact_size(egui::vec2(44.0, 44.0)),
                                );
                            }
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(&name).color(TEXT).strong());
                                    if verified {
                                        ui.label(
                                            egui::RichText::new("✔ Verificeret")
                                                .color(GREEN)
                                                .size(11.0)
                                                .strong(),
                                        );
                                    }
                                    if !author.is_empty() {
                                        ui.weak(format!("af {author}"));
                                    }
                                });
                                if !description.is_empty() {
                                    ui.label(
                                        egui::RichText::new(&description).color(MUTED).size(12.0),
                                    );
                                }
                                if !tags.is_empty() {
                                    ui.label(
                                        egui::RichText::new(
                                            tags.iter()
                                                .map(|t| format!("#{t}"))
                                                .collect::<Vec<_>>()
                                                .join(" "),
                                        )
                                        .color(MUTED)
                                        .size(11.0),
                                    );
                                }
                                ui.horizontal(|ui| {
                                    if !latest.is_empty() {
                                        ui.weak(format!("Nyeste: v{latest}"));
                                    }
                                    match installed.as_deref() {
                                        None => {
                                            if !latest.is_empty()
                                                && ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("Installér")
                                                                .color(WHITE)
                                                                .strong(),
                                                        )
                                                        .fill(BLURPLE),
                                                    )
                                                    .clicked()
                                            {
                                                install_action =
                                                    Some((id.clone(), latest.clone(), false));
                                            }
                                        }
                                        Some(current) => {
                                            ui.colored_label(GREEN, format!("Installeret v{current}"));
                                            if !latest.is_empty()
                                                && version_newer(&latest, current)
                                                && ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("Opdatér")
                                                                .color(WHITE)
                                                                .strong(),
                                                        )
                                                        .fill(BLURPLE),
                                                    )
                                                    .clicked()
                                            {
                                                install_action =
                                                    Some((id.clone(), latest.clone(), true));
                                            }
                                        }
                                    }
                                });
                            });
                        });
                    });
                ui.add_space(4.0);
            }
            if let Some((plugin_id, version, is_update)) = install_action {
                self.mutate(
                    cmd_tx,
                    "admin.plugins.edit",
                    if is_update {
                        "plugins.update"
                    } else {
                        "plugins.install"
                    },
                    Some(json!({ "pluginId": plugin_id, "version": version })),
                    if is_update {
                        "Pluginet er opdateret."
                    } else {
                        "Pluginet er installeret."
                    },
                );
            }
            let _ = base_url;
        }
    }

    // ------------------------------------------------- Channels & categories
    fn ui_channels(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        permissions: &[String],
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        let categories = state.sorted_categories();
        let channels: Vec<Channel> = state
            .sorted_channels()
            .into_iter()
            .filter(|c| !c.is_dm)
            .collect();

        for cat in &categories {
            self.category_names
                .entry(cat.id)
                .or_insert_with(|| cat.name.clone());
        }
        for ch in &channels {
            self.channel_names
                .entry(ch.id)
                .or_insert_with(|| ch.name.clone());
            self.channel_topics
                .entry(ch.id)
                .or_insert_with(|| ch.topic.clone().unwrap_or_default());
            self.channel_private
                .entry(ch.id)
                .or_insert(ch.private);
        }

        let can_channels = has_permission(permissions, "MANAGE_CHANNELS");
        let can_categories = has_permission(permissions, "MANAGE_CATEGORIES");
        let can_perms = has_permission(permissions, "MANAGE_CHANNEL_PERMISSIONS");

        if let Some(target) = self.confirm_delete {
            let question = match target {
                DeleteTarget::Category(id) => {
                    let name = categories
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| c.name.clone())
                        .unwrap_or_default();
                    format!("Slet kategorien \"{name}\" og alle dens kanaler?")
                }
                DeleteTarget::Channel(id) => {
                    let name = channels
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| c.name.clone())
                        .unwrap_or_default();
                    format!("Slet kanalen \"{name}\"?")
                }
            };
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(WARN, question);
                if ui.button("Ja, slet").clicked() {
                    self.confirm_delete = None;
                    match target {
                        DeleteTarget::Category(id) => self.mutate(
                            cmd_tx,
                            "admin.channels.edit",
                            "categories.delete",
                            Some(json!({ "categoryId": id })),
                            "Kategorien er slettet.",
                        ),
                        DeleteTarget::Channel(id) => self.mutate(
                            cmd_tx,
                            "admin.channels.edit",
                            "channels.delete",
                            Some(json!({ "channelId": id })),
                            "Kanalen er slettet.",
                        ),
                    }
                }
                if ui.button("Annuller").clicked() {
                    self.confirm_delete = None;
                }
            });
            ui.separator();
        }

        ui.heading(egui::RichText::new("Kategorier og kanaler").color(TEXT));
        hint(ui, "En kategori er en mappe i venstre side, som samler kanaler. En tekstkanal er til skriftlige beskeder. En stemmekanal er til samtaler med lyd og video.");
        hint(ui, "Skriv et nyt navn eller emne og tryk Gem for at ændre en kategori eller kanal. Pilene ændrer rækkefølgen.");
        ui.add_space(4.0);
        if categories.is_empty() {
            ui.weak("Ingen kategorier endnu.");
        }
        let cat_ids: Vec<i64> = categories.iter().map(|c| c.id).collect();
        for (cat_index, cat) in categories.iter().enumerate() {
            ui.horizontal(|ui| {
                if can_categories {
                    if ui
                        .add_enabled(cat_index > 0, egui::Button::new("↑"))
                        .on_hover_text("Flyt kategori op")
                        .clicked()
                    {
                        let mut ids = cat_ids.clone();
                        ids.swap(cat_index, cat_index - 1);
                        self.mutate(
                            cmd_tx,
                            "admin.channels.edit",
                            "categories.reorder",
                            Some(json!({ "categoryIds": ids })),
                            "Rækkefølgen er gemt.",
                        );
                    }
                    if ui
                        .add_enabled(cat_index + 1 < cat_ids.len(), egui::Button::new("↓"))
                        .on_hover_text("Flyt kategori ned")
                        .clicked()
                    {
                        let mut ids = cat_ids.clone();
                        ids.swap(cat_index, cat_index + 1);
                        self.mutate(
                            cmd_tx,
                            "admin.channels.edit",
                            "categories.reorder",
                            Some(json!({ "categoryIds": ids })),
                            "Rækkefølgen er gemt.",
                        );
                    }
                }
                                    hint(ui, "Kategorinavnet kan ændres. Tryk Gem bagefter. Slet fjerner kategorien og alle kanaler i den.");
                    let buf = self
                        .category_names
                        .entry(cat.id)
                        .or_insert_with(|| cat.name.clone());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(200.0)
                        .char_limit(32),
                );
                let new_name = buf.trim().to_string();
                let changed = !new_name.is_empty() && new_name != cat.name;
                if ui
                    .add_enabled(
                        can_categories && changed,
                        egui::Button::new("Gem"),
                    )
                    .clicked()
                {
                    self.mutate(
                        cmd_tx,
                        "admin.channels.edit",
                        "categories.update",
                        Some(json!({ "categoryId": cat.id, "name": new_name })),
                        "Kategorien er opdateret.",
                    );
                }
                if ui
                    .add_enabled(can_categories, egui::Button::new("Slet"))
                    .clicked()
                {
                    self.confirm_delete = Some(DeleteTarget::Category(cat.id));
                }
            });

            let in_cat: Vec<&Channel> = channels
                .iter()
                .filter(|c| c.category_id == Some(cat.id))
                .collect();
            let in_cat_ids: Vec<i64> = in_cat.iter().map(|c| c.id).collect();
            hint(ui, "For hver kanal: skriv navn og emne (en kort tekst om kanalen), vælg om den skal være privat (kun udvalgte kan se den), og tryk Gem. Rettigheder åbner særlige regler for netop denne kanal. Slet fjerner kanalen.");
            for (ch_index, ch) in in_cat.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.weak(if ch.is_voice() { "Stemme" } else { "Tekst" });
                    if can_channels {
                        if ui
                            .add_enabled(ch_index > 0, egui::Button::new("↑"))
                            .on_hover_text("Flyt kanal op")
                            .clicked()
                        {
                            let mut ids = in_cat_ids.clone();
                            ids.swap(ch_index, ch_index - 1);
                            self.mutate(
                                cmd_tx,
                                "admin.channels.edit",
                                "channels.reorder",
                                Some(json!({ "categoryId": cat.id, "channelIds": ids })),
                                "Rækkefølgen er gemt.",
                            );
                        }
                        if ui
                            .add_enabled(
                                ch_index + 1 < in_cat_ids.len(),
                                egui::Button::new("↓"),
                            )
                            .on_hover_text("Flyt kanal ned")
                            .clicked()
                        {
                            let mut ids = in_cat_ids.clone();
                            ids.swap(ch_index, ch_index + 1);
                            self.mutate(
                                cmd_tx,
                                "admin.channels.edit",
                                "channels.reorder",
                                Some(json!({ "categoryId": cat.id, "channelIds": ids })),
                                "Rækkefølgen er gemt.",
                            );
                        }
                    }
                    let buf = self
                        .channel_names
                        .entry(ch.id)
                        .or_insert_with(|| ch.name.clone());
                    ui.add(egui::TextEdit::singleline(buf).desired_width(150.0));
                    let new_name = buf.trim().to_string();
                    let name_changed = !new_name.is_empty() && new_name != ch.name;
                    let topic_buf = self.channel_topics.entry(ch.id).or_default();
                    ui.add(
                        egui::TextEdit::singleline(topic_buf)
                            .hint_text("Emne")
                            .desired_width(170.0),
                    );
                    let new_topic = topic_buf.trim().to_string();
                    let topic_changed = new_topic != ch.topic.clone().unwrap_or_default();
                    let mut private_val = *self.channel_private.entry(ch.id).or_insert(ch.private);
                    let private_changed = ui.checkbox(&mut private_val, "Privat").changed();
                    if private_changed {
                        self.channel_private.insert(ch.id, private_val);
                    }
                    if ui
                        .add_enabled(
                            can_channels && (name_changed || topic_changed || private_changed),
                            egui::Button::new("Gem"),
                        )
                        .clicked()
                    {
                        self.mutate(
                            cmd_tx,
                            "admin.channels.edit",
                            "channels.update",
                            Some(json!({
                                "channelId": ch.id,
                                "name": new_name,
                                "topic": new_topic,
                                "private": private_val,
                            })),
                            "Kanalen er opdateret.",
                        );
                    }
                    if can_perms
                        && ui
                            .button(if self.perm_channel == Some(ch.id) {
                                "Luk rettigheder"
                            } else {
                                "Rettigheder"
                            })
                            .on_hover_text("Åbn eller luk særlige regler for denne kanal.")
                            .clicked()
                    {
                        if self.perm_channel == Some(ch.id) {
                            self.perm_channel = None;
                        } else {
                            self.perm_channel = Some(ch.id);
                            self.perm_selected.clear();
                            self.perm_role_id = None;
                            self.perm_user_id = None;
                            self.data.remove("admin.channelperms");
                            self.loading.remove("admin.channelperms");
                            self.query(
                                cmd_tx,
                                "admin.channelperms",
                                "channels.getPermissions",
                                Some(json!({ "channelId": ch.id })),
                            );
                        }
                    }
                    if ui
                        .add_enabled(can_channels, egui::Button::new("Slet"))
                        .clicked()
                    {
                        self.confirm_delete = Some(DeleteTarget::Channel(ch.id));
                    }
                });
                if can_perms && self.perm_channel == Some(ch.id) {
                    self.ui_channel_perms(ui, state, ch.id, cmd_tx);
                }
            }
            ui.add_space(4.0);
        }

        // Uncategorized channels (no reorder because the API needs a category id).
        if channels.iter().any(|c| c.category_id.is_none()) {
            hint(ui, "Kanaler uden for en kategori. Du kan ændre navn, emne, privat og rettigheder på samme måde som i en kategori.");
        }
        ui.add_space(4.0);
        for ch in channels.iter().filter(|c| c.category_id.is_none()) {
            ui.horizontal(|ui| {
                ui.weak(if ch.is_voice() { "Stemme" } else { "Tekst" });
                let buf = self
                    .channel_names
                    .entry(ch.id)
                    .or_insert_with(|| ch.name.clone());
                ui.add(egui::TextEdit::singleline(buf).desired_width(160.0));
                let new_name = buf.trim().to_string();
                let name_changed = !new_name.is_empty() && new_name != ch.name;
                let topic_buf = self.channel_topics.entry(ch.id).or_default();
                ui.add(
                    egui::TextEdit::singleline(topic_buf)
                        .hint_text("Emne")
                        .desired_width(180.0),
                );
                let new_topic = topic_buf.trim().to_string();
                let topic_changed = new_topic != ch.topic.clone().unwrap_or_default();
                let mut private_val = *self.channel_private.entry(ch.id).or_insert(ch.private);
                let private_changed = ui.checkbox(&mut private_val, "Privat").changed();
                if private_changed {
                    self.channel_private.insert(ch.id, private_val);
                }
                if ui
                    .add_enabled(
                        can_channels && (name_changed || topic_changed || private_changed),
                        egui::Button::new("Gem"),
                    )
                    .clicked()
                {
                    self.mutate(
                        cmd_tx,
                        "admin.channels.edit",
                        "channels.update",
                        Some(json!({
                            "channelId": ch.id,
                            "name": new_name,
                            "topic": new_topic,
                            "private": private_val,
                        })),
                        "Kanalen er opdateret.",
                    );
                }
                if can_perms
                    && ui
                        .button(if self.perm_channel == Some(ch.id) {
                            "Luk rettigheder"
                        } else {
                            "Rettigheder"
                        })
                        .on_hover_text("Åbn eller luk særlige regler for denne kanal.")
                        .clicked()
                {
                    if self.perm_channel == Some(ch.id) {
                        self.perm_channel = None;
                    } else {
                        self.perm_channel = Some(ch.id);
                        self.perm_selected.clear();
                        self.data.remove("admin.channelperms");
                        self.loading.remove("admin.channelperms");
                        self.query(
                            cmd_tx,
                            "admin.channelperms",
                            "channels.getPermissions",
                            Some(json!({ "channelId": ch.id })),
                        );
                    }
                }
                if ui
                    .add_enabled(can_channels, egui::Button::new("Slet"))
                    .clicked()
                {
                    self.confirm_delete = Some(DeleteTarget::Channel(ch.id));
                }
            });
            if can_perms && self.perm_channel == Some(ch.id) {
                self.ui_channel_perms(ui, state, ch.id, cmd_tx);
            }
        }

        if can_categories {
            ui.separator();
            hint(ui, "Skriv et navn og tryk Tilføj kategori for at lave en ny mappe til kanaler.");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_category)
                        .hint_text("Ny kategori")
                        .desired_width(210.0)
                        .char_limit(32),
                );
                let name = self.new_category.trim().to_string();
                if ui
                    .add_enabled(!name.is_empty(), egui::Button::new("Tilføj kategori"))
                    .clicked()
                {
                    self.new_category.clear();
                    self.mutate(
                        cmd_tx,
                        "admin.channels.edit",
                        "categories.add",
                        Some(json!({ "name": name })),
                        "Kategorien er oprettet.",
                    );
                }
            });
        }

        if can_channels {
            ui.add_space(10.0);
            ui.strong("Ny kanal");
            hint(ui, "Vælg en kategori og om det skal være en tekst- eller stemmekanal. Skriv et navn og tryk Tilføj kanal.");
            if categories.is_empty() {
                ui.weak("Opret en kategori først.");
                return;
            }
            if self.new_channel_category.is_none()
                || !categories
                    .iter()
                    .any(|c| Some(c.id) == self.new_channel_category)
            {
                self.new_channel_category = categories.first().map(|c| c.id);
            }
            ui.horizontal(|ui| {
                let selected_cat = categories
                    .iter()
                    .find(|c| Some(c.id) == self.new_channel_category)
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
                egui::ComboBox::from_id_salt("admin_new_channel_category")
                    .selected_text(selected_cat)
                    .show_ui(ui, |ui| {
                        for c in &categories {
                            ui.selectable_value(
                                &mut self.new_channel_category,
                                Some(c.id),
                                &c.name,
                            );
                        }
                    });
                let kind_label = if self.new_channel_kind == "VOICE" {
                    "Stemme"
                } else {
                    "Tekst"
                };
                egui::ComboBox::from_id_salt("admin_new_channel_kind")
                    .selected_text(kind_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.new_channel_kind,
                            "TEXT".to_string(),
                            "Tekst",
                        );
                        ui.selectable_value(
                            &mut self.new_channel_kind,
                            "VOICE".to_string(),
                            "Stemme",
                        );
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_channel_name)
                        .hint_text("Kanalnavn")
                        .desired_width(150.0)
                        .char_limit(27),
                );
                let name = self.new_channel_name.trim().to_string();
                if ui
                    .add_enabled(
                        !name.is_empty() && self.new_channel_category.is_some(),
                        egui::Button::new("Tilføj kanal"),
                    )
                    .clicked()
                {
                    let category_id = self.new_channel_category.unwrap();
                    self.new_channel_name.clear();
                    self.mutate(
                        cmd_tx,
                        "admin.channels.edit",
                        "channels.add",
                        Some(json!({
                            "name": name,
                            "type": self.new_channel_kind,
                            "categoryId": category_id,
                        })),
                        "Kanalen er oprettet.",
                    );
                }
            });
        }
    }

    fn ui_channel_perms(
        &mut self,
        ui: &mut egui::Ui,
        state: &ClientState,
        channel_id: i64,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        egui::Frame::none()
            .fill(SIDEBAR)
            .stroke(egui::Stroke::new(1.0, BORDER))
            .rounding(6.0)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("Særlige rettigheder for denne kanal")
                        .color(TEXT)
                        .strong(),
                );
                hint(ui, "Her kan du give en rolle eller en bruger andre regler for netop denne kanal end ellers. Fx at en rolle ikke må skrive, eller at en bruger godt må.");
                if self.loading.contains("admin.channelperms")
                    && !self.data.contains_key("admin.channelperms")
                {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Henter...");
                    });
                    return;
                }
                let Some(perms) = self.data.get("admin.channelperms").cloned() else {
                    return;
                };
                let role_perms = perms
                    .get("rolePermissions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let user_perms = perms
                    .get("userPermissions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for entry in &role_perms {
                    let rid = entry.get("roleId").and_then(Value::as_i64).unwrap_or(0);
                    let rname = state
                        .roles
                        .iter()
                        .find(|r| r.get("id").and_then(Value::as_i64) == Some(rid))
                        .and_then(|r| r.get("name").and_then(Value::as_str))
                        .unwrap_or("?");
                    let list = perm_names(entry);
                    ui.horizontal(|ui| {
                        ui.label(format!("Rolle {rname}: {}", list.join(", ")));
                        if ui.small_button("Redigér").clicked() {
                            self.perm_is_user = false;
                            self.perm_role_id = Some(rid);
                            self.perm_user_id = None;
                            self.perm_selected = list.iter().cloned().collect();
                        }
                        if ui.small_button("Slet").clicked() {
                            self.confirm_delete_perm = Some((false, rid));
                        }
                    });
                    if self.confirm_delete_perm == Some((false, rid)) {
                        ui.horizontal(|ui| {
                            ui.colored_label(WARN, "Fjern reglerne for denne bruger?");
                            if ui.button("Ja").clicked() {
                                self.confirm_delete_perm = None;
                                self.mutate(
                                    cmd_tx,
                                    "admin.perms.edit",
                                    "channels.deletePermissions",
                                    Some(json!({ "channelId": channel_id, "roleId": rid })),
                                    "De særlige regler er fjernet.",
                                );
                            }
                            if ui.button("Nej").clicked() {
                                self.confirm_delete_perm = None;
                            }
                        });
                    }
                }
                for entry in &user_perms {
                    let uid = entry.get("userId").and_then(Value::as_i64).unwrap_or(0);
                    let uname = state.user_name(uid);
                    let list = perm_names(entry);
                    ui.horizontal(|ui| {
                        ui.label(format!("Bruger {uname}: {}", list.join(", ")));
                        if ui.small_button("Redigér").clicked() {
                            self.perm_is_user = true;
                            self.perm_user_id = Some(uid);
                            self.perm_role_id = None;
                            self.perm_selected = list.iter().cloned().collect();
                        }
                        if ui.small_button("Slet").clicked() {
                            self.confirm_delete_perm = Some((true, uid));
                        }
                    });
                    if self.confirm_delete_perm == Some((true, uid)) {
                        ui.horizontal(|ui| {
                            ui.colored_label(WARN, "Fjern reglerne for denne bruger?");
                            if ui.button("Ja").clicked() {
                                self.confirm_delete_perm = None;
                                self.mutate(
                                    cmd_tx,
                                    "admin.perms.edit",
                                    "channels.deletePermissions",
                                    Some(json!({ "channelId": channel_id, "userId": uid })),
                                    "De særlige regler er fjernet.",
                                );
                            }
                            if ui.button("Nej").clicked() {
                                self.confirm_delete_perm = None;
                            }
                        });
                    }
                }
                ui.separator();
                hint(ui, "Vælg om reglerne skal gælde for en rolle eller for én bestemt bruger. Sæt flueben i det, personen må i denne kanal, og tryk Gem.");
                ui.horizontal(|ui| {
                    ui.label("Gælder for:");
                    ui.selectable_value(&mut self.perm_is_user, false, "Rolle");
                    ui.selectable_value(&mut self.perm_is_user, true, "Bruger");
                    if self.perm_is_user {
                        let users: Vec<(i64, String)> = state
                            .sorted_users()
                            .into_iter()
                            .map(|u| (u.id, u.name))
                            .collect();
                        let current = self
                            .perm_user_id
                            .map(|id| state.user_name(id))
                            .unwrap_or_else(|| "Vælg bruger".to_string());
                        egui::ComboBox::from_id_salt("perm_user")
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                for (id, name) in &users {
                                    ui.selectable_value(&mut self.perm_user_id, Some(*id), name);
                                }
                            });
                    } else {
                        let current = self
                            .perm_role_id
                            .and_then(|rid| {
                                state
                                    .roles
                                    .iter()
                                    .find(|r| r.get("id").and_then(Value::as_i64) == Some(rid))
                                    .and_then(|r| r.get("name").and_then(Value::as_str))
                                    .map(str::to_string)
                            })
                            .unwrap_or_else(|| "Vælg rolle".to_string());
                        egui::ComboBox::from_id_salt("perm_role")
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                for role in &state.roles {
                                    let rid = role.get("id").and_then(Value::as_i64).unwrap_or(0);
                                    let rname = role.get("name").and_then(Value::as_str).unwrap_or("");
                                    ui.selectable_value(&mut self.perm_role_id, Some(rid), rname);
                                }
                            });
                    }
                });
                hint(ui, "Se kanal lader brugeren se kanalen. Send beskeder gælder tekstkanaler. Deltag, Tal, Del skærm og Webcam gælder stemmekanaler.");
                ui.horizontal_wrapped(|ui| {
                    for (perm, label) in CHANNEL_PERMISSIONS {
                        let mut checked = self.perm_selected.contains(perm);
                        if ui.checkbox(&mut checked, label).changed() {
                            if checked {
                                self.perm_selected.insert(perm.to_string());
                            } else {
                                self.perm_selected.remove(perm);
                            }
                        }
                    }
                });
                let target_id = if self.perm_is_user {
                    self.perm_user_id
                } else {
                    self.perm_role_id
                };
                if let Some(target) = target_id {
                    if ui.button("Gem override").clicked() {
                        let allowed: Vec<String> = CHANNEL_PERMISSIONS
                            .iter()
                            .filter(|(p, _)| self.perm_selected.contains(*p))
                            .map(|(p, _)| p.to_string())
                            .collect();
                        let mut input = json!({
                            "channelId": channel_id,
                            "permissions": allowed,
                        });
                        if self.perm_is_user {
                            input["userId"] = json!(target);
                        } else {
                            input["roleId"] = json!(target);
                        }
                        self.mutate(
                            cmd_tx,
                            "admin.perms.edit",
                            "channels.updatePermissions",
                            Some(input),
                            "Kanalrettighederne er gemt.",
                        );
                    }
                }
            });
    }
}

fn perm_names(entry: &Value) -> Vec<String> {
    entry
        .get("permissions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn path_key(path: &[&str]) -> String {
    path.join(".")
}

fn get_path(value: &Value, path: &[&str]) -> Value {
    let mut cur = value;
    for key in path {
        match cur.get(*key) {
            Some(v) => cur = v,
            None => return Value::Null,
        }
    }
    cur.clone()
}

fn set_path(value: &mut Value, path: &[&str], new: Value) {
    if path.is_empty() {
        return;
    }
    if !value.is_object() {
        *value = json!({});
    }
    if path.len() == 1 {
        if let Some(obj) = value.as_object_mut() {
            obj.insert(path[0].to_string(), new);
        }
    } else if let Some(obj) = value.as_object_mut() {
        let child = obj.entry(path[0].to_string()).or_insert_with(|| json!({}));
        set_path(child, &path[1..], new);
    }
}

fn value_to_display_number(v: &Value) -> String {
    if let Some(n) = v.as_i64() {
        n.to_string()
    } else if let Some(n) = v.as_f64() {
        if (n.fract()).abs() < f64::EPSILON {
            format!("{n:.0}")
        } else {
            n.to_string()
        }
    } else {
        String::new()
    }
}

fn fmt_bytes(bytes: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes.max(0.0);
    let mut idx = 0;
    while value >= 1024.0 && idx + 1 < units.len() {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{value:.0} {}", units[idx])
    } else {
        format!("{value:.1} {}", units[idx])
    }
}

fn fmt_ms(ms: Option<i64>) -> String {
    use chrono::{Local, TimeZone};
    ms.and_then(|m| Local.timestamp_millis_opt(m).single())
        .map(|t| t.format("%d-%m-%Y %H:%M").to_string())
        .unwrap_or_else(|| "ukendt".to_string())
}


fn latest_version_timestamp(entry: &Value) -> i64 {
    entry
        .get("versions")
        .and_then(Value::as_array)
        .and_then(|v| v.iter().filter_map(|x| x.get("timestamp").and_then(Value::as_i64)).max())
        .unwrap_or(0)
}

fn version_parts(v: &str) -> Vec<u64> {
    v.trim_start_matches('v')
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse::<u64>().ok())
        .collect()
}

fn version_newer(next: &str, current: &str) -> bool {
    let a = version_parts(next);
    let b = version_parts(current);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}



fn metric_range_label(range: &str) -> &'static str {
    match range {
        "5m" => "5 minutter",
        "15m" => "15 minutter",
        "1h" => "1 time",
        "6h" => "6 timer",
        "24h" => "24 timer",
        "7d" => "7 dage",
        "30d" => "30 dage",
        _ => "Valgt tidsrum",
    }
}

fn storage_field_hint(field: &str) -> &'static str {
    match field {
        "storageUploadEnabled" => "Lad brugere uploade filer og billeder.",
        "storageFileSharingInDirectMessages" => "Lad brugere sende filer i private beskeder.",
        "storageQuota" => "Største samlede plads til alle filer på serveren, skrevet i bytes.",
        "storageUploadMaxFileSize" => "Den største fil, en bruger må uploade, skrevet i bytes.",
        "storageMaxAvatarSize" => "Den største filstørrelse for et profilbillede, skrevet i bytes.",
        "storageMaxBannerSize" => "Den største filstørrelse for et banner, skrevet i bytes.",
        "storageMaxFilesPerMessage" => "Hvor mange filer der må være i én besked.",
        "storageSpaceQuotaByUser" => "Hvor meget én bruger må uploade i alt, skrevet i bytes. 0 betyder ingen grænse.",
        "storageOverflowAction" => "Vælg, hvad der skal ske, når lageret er fuldt: afvis nye uploads, eller slet de ældste filer.",
        "storageSignedUrlsEnabled" => "Brug links, der kun virker i et stykke tid. Det gør det sværere at dele filer med andre.",
        "storageSignedUrlsTtlSeconds" => "Hvor mange sekunder et midlertidigt fillink virker. 60 er 1 minut, 3600 er 1 time.",
        "storageSignedUrlsIncludeAssets" => "Brug også midlertidige links til billeder og andre filer, som siden viser frem.",
        "storageImageOptimizationEnabled" => "Gør uploadede billeder mindre, så de bruger mindre plads.",
        "storageImageOptimizationQuality" => "Hvor skarpe billederne skal være efter formindskelse. 1 er lav kvalitet, 100 er bedst.",
        "storageMediaProxyEnabled" => "Lad serveren hente billeder og videoer fra andre sider, så brugernes egne adresser ikke bliver delt.",
        "storageMediaProxyMaxSize" => "Den største fil, serveren må hente fra en anden side, skrevet i bytes.",
        "storageMediaProxyTimeoutSeconds" => "Hvor mange sekunder serveren må vente på et svar fra en anden side.",
        "storageMediaProxyCacheSeconds" => "Hvor mange sekunder serveren gemmer et hentet billede eller en video.",
        "storageMediaProxyMaxRedirects" => "Hvor mange gange serveren må følge et videresendt link.",
        _ => "Indstilling for filer og lagerplads.",
    }
}

fn rate_limiter_hint(key: &str) -> &'static str {
    match key {
        "login" => "Hvor ofte nogen må forsøge at logge ind.",
        "joinServer" => "Hvor ofte nogen må forsøge at komme ind på serveren med en invitation.",
        "useSecretToken" => "Hvor ofte et hemmeligt login-link må bruges.",
        "password" => "Hvor ofte nogen må prøve en adgangskode.",
        "sendMessage" => "Hvor mange beskeder en bruger må sende.",
        "search" => "Hvor ofte en bruger må søge.",
        "signalTyping" => "Hvor ofte appen må vise 'skriver...'.",
        "joinVoiceChannel" => "Hvor ofte en bruger må skifte til en stemmekanal.",
        "voiceReaction" => "Hvor ofte en bruger må sende lydeffekter i en stemmekanal.",
        "voiceState" => "Hvor ofte mikrofonen må slås til eller fra.",
        "voiceStream" => "Hvor ofte en lyd- eller videostrøm må startes.",
        "mediaProxy" => "Hvor ofte serveren må hente billeder og videoer fra andre sider.",
        _ => "Grænse for, hvor ofte handlingen må ske.",
    }
}

fn login_lockout_hint(key: &str) -> &'static str {
    match key {
        "maxFailures" => "Antal forkerte adgangskoder, før login bliver låst.",
        "windowMs" => "Hvor lang tid de forkerte forsøg tælles over. 1000 ms er 1 sekund.",
        "blockMs" => "Hvor længe login er låst efter for mange forkerte forsøg. 1000 ms er 1 sekund.",
        "maxBlockMs" => "Den længste tid login må være låst. 1000 ms er 1 sekund.",
        _ => "Indstilling for at blokere login efter for mange fejl.",
    }
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(egui::RichText::new(text).color(MUTED).size(11.0)).wrap(),
    );
}

/// Only plain web links are handed to the browser. Whitespace, control
/// characters and quotes could change how Windows parses the URL.
pub(crate) fn is_safe_external_url(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    !rest.is_empty()
        && rest.chars().all(|c| {
            !c.is_control() && !c.is_whitespace() && !matches!(c, '"' | '\'' | '\\' | '<' | '>' | '`')
        })
}

pub(crate) fn open_url(url: &str) {
    if !is_safe_external_url(url) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &str| -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        };
        let verb = wide("open");
        let target = wide(url);
        unsafe {
            let _ = ShellExecuteW(
                HWND(std::ptr::null_mut()),
                PCWSTR(verb.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR(std::ptr::null()),
                PCWSTR(std::ptr::null()),
                SW_SHOWNORMAL,
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = url;
    }
}

#[cfg(test)]
mod url_tests {
    use super::is_safe_external_url;

    #[test]
    fn only_plain_web_links_are_opened() {
        assert!(is_safe_external_url("https://example.com/a?b=1&c=2#x"));
        assert!(is_safe_external_url("http://localhost:4991/docs"));
        assert!(!is_safe_external_url("javascript:alert(1)"));
        assert!(!is_safe_external_url("ftp://example.com/file"));
        assert!(!is_safe_external_url("https://example.com/a b"));
        assert!(!is_safe_external_url("https://example.com/\" --arg"));
        assert!(!is_safe_external_url("https://example.com/\nnext"));
        assert!(!is_safe_external_url("https://"));
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn admin_window_fits_small_screen() {
        let state = ClientState::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut images = ImageCache::new();
        for (sw, sh) in [(1024.0, 600.0), (800.0, 600.0), (640.0, 480.0)] {
            let ctx = egui::Context::default();
            let mut panel = AdminPanel::new();
            panel.open_channels();
            let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(sw, sh));
            let perms = vec!["*".to_string()];
            for tab in AdminTab::ALL {
                panel.tab = tab;
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        panel.ui(ctx, &state, &perms, "http://localhost", &cmd_tx, &mut images);
                    });
                }
                let rect = ctx
                    .memory(|m| m.area_rect(egui::Id::new("Serverindstillinger")))
                    .expect("settings window rect");
                assert!(
                    rect.width() <= screen.width() + 1.0,
                    "{sw}x{sh} {tab:?}: window too wide: {} > {}",
                    rect.width(),
                    screen.width()
                );
                assert!(
                    rect.height() <= screen.height() + 1.0,
                    "{sw}x{sh} {tab:?}: window too tall: {} > {}",
                    rect.height(),
                    screen.height()
                );
                assert!(
                    rect.left() >= -1.0 && rect.top() >= -1.0,
                    "{sw}x{sh} {tab:?}: window off-screen: {:?}",
                    rect.min
                );
                let used = ctx.used_rect();
                assert!(
                    used.max.x <= rect.max.x + 2.0 && used.max.y <= rect.max.y + 2.0,
                    "{sw}x{sh} {tab:?}: content overflows window: used={used:?} window={rect:?}"
                );
            }
            panel.tab = AdminTab::Channels;
            panel.error = Some("En lang fejlbesked fra serveren om noget der gik galt.".to_string());
            panel.message = Some("Indstillinger gemt.".to_string());
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    panel.ui(ctx, &state, &perms, "http://localhost", &cmd_tx, &mut images);
                });
            }
            let rect = ctx
                .memory(|m| m.area_rect(egui::Id::new("Serverindstillinger")))
                .expect("settings window rect");
            assert!(
                rect.width() <= screen.width() + 1.0 && rect.height() <= screen.height() + 1.0,
                "{sw}x{sh} banner: window too big: {rect:?}"
            );
        }
    }

    #[test]
    fn reopening_plugin_view_refetches_data() {
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut panel = AdminPanel::new();
        panel.open_plugin_view(&cmd_tx, "demo".to_string());
        panel.on_rpc_data(
            "plugin.settings:demo",
            json!({"definitions": [], "values": {"a": 1}, "secretsSet": []}),
        );
        panel.on_rpc_data("plugin.caps:demo", json!({"capabilities": []}));
        assert!(panel.data.contains_key("plugin.settings:demo"));
        panel.open_plugin_view(&cmd_tx, "demo".to_string());
        assert!(!panel.data.contains_key("plugin.settings:demo"));
        assert!(!panel.data.contains_key("plugin.caps:demo"));
    }

    #[test]
    fn plugin_sidebar_links_and_view_fit_small_screen() {
        let state = ClientState::default();
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut images = ImageCache::new();
        let perms = vec!["*".to_string()];
        for (sw, sh) in [(1024.0, 600.0), (800.0, 600.0), (640.0, 480.0)] {
            let ctx = egui::Context::default();
            let mut panel = AdminPanel::new();
            panel.open_channels();
            panel.on_rpc_data(
                "admin.plugins",
                json!({ "plugins": [{
                    "id": "demo",
                    "name": "Et meget langt plugin-navn til test",
                    "version": "1.2.3",
                    "author": "Testforfatter",
                    "description": "Et plugin der bruges til at teste layoutet i serverindstillinger.",
                    "homepage": "https://example.com/plugins/demo/with/a/long/path",
                    "enabled": true
                }] }),
            );
            panel.open_plugin_view(&cmd_tx, "demo".to_string());
            panel.on_rpc_data(
                "plugin.settings:demo",
                json!({
                    "definitions": [
                        {"key": "enabled", "name": "Aktiv", "type": "boolean", "defaultValue": true},
                        {"key": "count", "name": "Antal", "type": "number", "defaultValue": 3},
                        {"key": "token", "name": "Token", "type": "secret", "defaultValue": ""},
                        {"key": "mode", "name": "Tilstand", "type": "enum", "defaultValue": "fast", "options": [{"value": "fast", "label": "Hurtig"}, {"value": "slow", "label": "Langsom"}]}
                    ],
                    "values": {"enabled": true, "count": 3, "mode": "fast"},
                    "secretsSet": ["token"]
                }),
            );
            panel.on_rpc_data(
                "plugin.commands:demo",
                json!({ "demo": [{
                    "name": "ping",
                    "description": "Send en testbesked",
                    "args": [{"name": "tekst", "type": "string", "required": true, "description": "Tekst at sende"}]
                }] }),
            );
            panel.on_rpc_data(
                "plugin.logs:demo",
                json!([{"type": "info", "timestamp": 1_700_000_000_000i64, "message": "Plugin startet", "pluginId": "demo"}]),
            );
            panel.on_rpc_data(
                "plugin.roles",
                json!([{"id": 1, "name": "Admin"}, {"id": 2, "name": "Bruger"}]),
            );
            panel.on_rpc_data(
                "plugin.caps:demo",
                json!({ "capabilities": [{
                    "type": "command",
                    "name": "ping",
                    "description": "Send en testbesked",
                    "configured": false,
                    "defaultAccess": {"mode": "public", "roleIds": []}
                }] }),
            );
            let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(sw, sh));
            for tab in 0..4 {
                panel.plugin_view_tab = tab;
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        panel.ui(ctx, &state, &perms, "http://localhost", &cmd_tx, &mut images);
                    });
                }
                let rect = ctx
                    .memory(|m| m.area_rect(egui::Id::new("Serverindstillinger")))
                    .expect("settings window rect");
                assert!(
                    rect.width() <= screen.width() + 1.0 && rect.height() <= screen.height() + 1.0,
                    "{sw}x{sh} plugin tab {tab}: window too big: {rect:?}"
                );
            }
            // The plugin link must be present in the sidebar data path.
            let label_ok = panel
                .data
                .get("admin.plugins")
                .and_then(|d| d.get("plugins"))
                .and_then(Value::as_array)
                .map(|a| a.iter().any(|p| p.get("enabled").and_then(Value::as_bool) == Some(true)))
                .unwrap_or(false);
            assert!(label_ok);
        }
    }
}
