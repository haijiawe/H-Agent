//! The write half of the provider panel.
//!
//! This module owns the two files a provider switch touches: `config.json` and
//! the OAuth token file. It is deliberately in `h-agent-cli`; `h-agent-server`
//! only sees the [`h_agent_server::providers_route::Admin`] trait.
//!
//! The rule that shapes every method here: a token belongs to the line named in
//! its `preset`. A switch refuses to point a new provider at a token file that
//! says something else. The UI can then ask for a key or a browser login instead
//! of sending one provider's bearer to another host.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use h_agent_config::subscription::{self, SubscriptionLine};
use h_agent_config::{Config, CustomProviderConfig, ModelDefaultConfig};
use h_agent_server::providers_route::{
    Admin, AdminError, CatalogModel, CatalogReply, CatalogRequest, CurrentModelReply, CustomModel,
    CustomProvider, CustomProviderRequest, CustomProvidersReply, DefaultsReply, DefaultsRequest,
    DraftCatalogRequest, EffortReply, EffortRequest, KeyRequest, ModelDefaults, ModelSwitchReply,
    Mutation, OAuthRequest, OAuthStart, OAuthStatus, ProbeReply, ProbeRequest, ProviderStatus,
    SelectRequest,
};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;

/// OAuth fields whose value belonged to the *old* preset. Keeping any of them
/// while changing `preset` would let a stale client id or endpoint win over the
/// new preset's defaults, so a built-in switch removes them. `tokenFile` and
/// `region` are deliberately kept: the first is the operator's chosen location,
/// the second is deployment state.
const PRESET_FIELDS: &[&str] = &[
    "deviceAuthorizationUrl",
    "deviceTokenUrl",
    "deviceVerificationUrl",
    "authorizeUrl",
    "tokenUrl",
    "copilotTokenUrl",
    "clientId",
    "clientSecret",
    "scope",
    "audience",
    "tokenStyle",
    "redirectUri",
];

pub struct ProviderAdmin {
    inner: Arc<Inner>,
}

#[derive(Clone, PartialEq, Eq)]
struct StartLine {
    provider: String,
    preset: String,
    account: String,
    base_url: String,
}

impl StartLine {
    fn capture(cfg: &Config) -> Self {
        Self {
            provider: cfg.provider.trim().to_string(),
            preset: cfg.oauth.preset_name(),
            account: cfg.oauth.account.trim().to_string(),
            base_url: cfg.base_url.trim().to_string(),
        }
    }

    /// True when the operator changed none of the fields a login would replace.
    /// A model edit is irrelevant; a provider, preset, account or gateway edit
    /// is not.
    fn unchanged(&self, cfg: &Config) -> bool {
        self.provider == cfg.provider.trim()
            && self.preset == cfg.oauth.preset_name()
            && self.account == cfg.oauth.account.trim()
            && self.base_url == cfg.base_url.trim()
    }
}

struct Inner {
    path: PathBuf,
    cfg: Mutex<Config>,
    /// The model every live `WebRunner` reads when it rebuilds a resident host.
    /// Shared with the web layer; a change here must bump `model_epoch` so the
    /// next turn drops hosts built against the previous model.
    runtime_model: Arc<Mutex<String>>,
    model_epoch: Arc<AtomicU64>,
    /// The reasoning level this process asks for, independent of the file. The
    /// web runner reads it when it rebuilds a host, so a change reaches the
    /// next turn without a restart. Empty means "whatever `config.json` says".
    runtime_effort: Arc<Mutex<String>>,
    /// Serialises the read-patch-validate-rename cycle. The config lock alone is
    /// not enough: `set_key` may drop it while a token is written, and two
    /// writers would otherwise share one temporary file.
    write_lock: Mutex<()>,
    jobs: Mutex<HashMap<String, Arc<Mutex<OAuthStatus>>>>,
    next: AtomicU64,
}

impl Inner {
    /// Write `config.json` while the caller already holds the config guard.
    /// Holding the guard across the token operation and this write is what
    /// prevents two admin calls from interleaving a token for one line with a
    /// config for another. The write lock serialises the file cycle itself.
    fn patch_locked(
        &self,
        cfg: &mut Config,
        provider: &str,
        model: &str,
        oauth_preset: &str,
        account: &str,
    ) -> Result<Config, String> {
        let _write = self
            .write_lock
            .lock()
            .map_err(|_| "the provider write lock is poisoned".to_string())?;
        let next = write_config(&self.path, provider, model, oauth_preset, account)?;
        *cfg = next.clone();
        Ok(next)
    }

    /// Apply a completed browser login only if the operator has not switched
    /// away. The config guard is held from the check through the token write
    /// and the rename, so a concurrent select cannot slip between them.
    fn finish_oauth(
        &self,
        line: &SubscriptionLine,
        token: &crate::oauth::StoredToken,
        start: &StartLine,
    ) -> Result<(), String> {
        let mut cfg = self
            .cfg
            .lock()
            .map_err(|_| "the provider config lock is poisoned".to_string())?;
        // `unchanged` includes account and baseUrl. Comparing only the provider
        // or preset let a same-line account/gateway edit be silently undone by
        // a login that started before that edit.
        if !start.unchanged(&cfg) {
            return Err(format!(
                "登录完成，但当前线路已切换；{} 的凭据未写入，请切回后重新登录",
                line.label
            ));
        }
        let target_cfg = ProviderAdmin::line_config(&cfg, line, &start.account);
        crate::oauth::save_token_for(&target_cfg, token)?;
        self.patch_locked(&mut cfg, line.id, "", line.id, &start.account)
            .map_err(|err| format!("token 已保存，但 config.json 未更新：{err}"))?;
        Ok(())
    }
}

impl ProviderAdmin {
    pub fn new(path: PathBuf, cfg: Config) -> Self {
        let model = cfg.model.trim().to_string();
        Self::with_runtime_model(
            path,
            cfg,
            Arc::new(Mutex::new(model)),
            Arc::new(AtomicU64::new(0)),
        )
    }

    /// Build an admin whose writes also move the running web runner's model.
    /// Tests and one-shot CLI calls use [`Self::new`], which keeps a private
    /// state no runner observes.
    pub fn with_runtime_model(
        path: PathBuf,
        cfg: Config,
        runtime_model: Arc<Mutex<String>>,
        model_epoch: Arc<AtomicU64>,
    ) -> Self {
        Self::with_runtime_state(
            path,
            cfg,
            runtime_model,
            model_epoch,
            Arc::new(Mutex::new(String::new())),
        )
    }

    /// Same, plus the reasoning level the runner asks for. The two sides hold
    /// the same `Arc`, so a chip in the composer and a write in settings move
    /// the same value without a restart.
    pub fn with_runtime_state(
        path: PathBuf,
        cfg: Config,
        runtime_model: Arc<Mutex<String>>,
        model_epoch: Arc<AtomicU64>,
        runtime_effort: Arc<Mutex<String>>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                path,
                cfg: Mutex::new(cfg),
                runtime_model,
                model_epoch,
                runtime_effort,
                write_lock: Mutex::new(()),
                jobs: Mutex::new(HashMap::new()),
                next: AtomicU64::new(1),
            }),
        }
    }

    fn lock_config(&self) -> Result<std::sync::MutexGuard<'_, Config>, AdminError> {
        self.inner
            .cfg
            .lock()
            .map_err(|_| AdminError::internal("the provider config lock is poisoned"))
    }

    /// A copy that asks the credential helpers about `line`, without changing
    /// the file. `baseUrl` is cleared because a built-in line's endpoint belongs
    /// to the catalogue; carrying a gateway from the old line would point the
    /// new provider at the wrong host.
    fn line_config(cfg: &Config, line: &SubscriptionLine, account: &str) -> Config {
        let mut next = cfg.clone();
        next.provider = line.id.to_string();
        next.base_url.clear();
        next.oauth.preset = line.id.to_string();
        next.oauth.account = account.trim().to_string();
        next
    }

    /// A temporary config that points one custom platform at its own endpoint.
    /// The endpoint lives in the custom row, not in `config.baseUrl`, so a later
    /// switch to a built-in line cannot inherit it by accident.
    fn custom_config(cfg: &Config, custom: &CustomProviderConfig, account: &str) -> Config {
        let mut next = cfg.clone();
        next.provider = custom.id.clone();
        next.base_url.clear();
        next.oauth.preset = custom.id.clone();
        next.oauth.account = account.trim().to_string();
        next.fallback.clear();
        next
    }

    fn custom_credential(cfg: &Config, custom: &CustomProviderConfig) -> &'static str {
        // Plugin-managed rows resolve credentials through the plugin's own
        // account pool / token refresh on every request.
        if custom.auth.trim() == "plugin" {
            return "plugin";
        }
        // The runtime reads the referenced variable first and falls back to
        // the stored token only when it is absent. Report the same order so
        // the panel never claims a token is in force while the env wins.
        if !custom.api_key_env.trim().is_empty()
            && std::env::var(custom.api_key_env.trim())
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false)
        {
            return "environment";
        }
        let target = Self::custom_config(cfg, custom, "");
        if crate::oauth::stored_preset(&target)
            .ok()
            .flatten()
            .is_some_and(|preset| preset.eq_ignore_ascii_case(&custom.id))
        {
            return "token-file";
        }
        if std::env::var("H_AGENT_API_KEY")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
        {
            return "global-environment";
        }
        "missing"
    }

    fn custom_view(cfg: &Config, custom: &CustomProviderConfig) -> CustomProvider {
        let active = cfg.provider.trim() == custom.id;
        CustomProvider {
            id: custom.id.clone(),
            label: custom.label.clone(),
            api: custom.api.clone(),
            base_url: custom.base_url.clone(),
            api_key_env: custom.api_key_env.clone(),
            models: custom
                .models
                .iter()
                .map(|model| CustomModel {
                    id: model.id.clone(),
                    name: model.name.clone(),
                })
                .collect(),
            active,
            active_model: if active {
                cfg.model.trim().to_string()
            } else {
                String::new()
            },
            credential: Self::custom_credential(cfg, custom).to_string(),
            auth: custom.auth.clone(),
            plugin: custom.plugin.clone(),
            provider_status: None,
        }
    }

    /// Ask each distinct plugin for the status cards of its managed rows.
    /// Status is best-effort: a missing plugin, missing capability, timeout or
    /// malformed answer only leaves the card absent.
    fn attach_plugin_statuses(cfg: &Config, views: &mut [CustomProvider]) {
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, view) in views.iter().enumerate() {
            if view.auth.trim() == "plugin" && !view.plugin.trim().is_empty() {
                groups
                    .entry(view.plugin.trim().to_string())
                    .or_default()
                    .push(index);
            }
        }
        for (plugin, indices) in groups {
            let Ok(host) = crate::pluginprovider::load_plugin_host(cfg, &plugin) else {
                continue;
            };
            if !host
                .capabilities(&plugin)
                .is_some_and(|capabilities| capabilities.provider_status)
            {
                continue;
            }
            for index in indices {
                let provider_id = views[index].id.clone();
                let Ok(status) = host.provider_status(&plugin, &provider_id) else {
                    continue;
                };
                views[index].provider_status = Some(ProviderStatus {
                    level: status.level,
                    summary: status.summary,
                    details: status.details,
                    updated_at: status.updated_at,
                });
            }
        }
    }

    fn custom_reply(cfg: &Config, message: String) -> CustomProvidersReply {
        let mut providers: Vec<CustomProvider> = cfg
            .custom_providers
            .iter()
            .map(|custom| Self::custom_view(cfg, custom))
            .collect();
        Self::attach_plugin_statuses(cfg, &mut providers);
        CustomProvidersReply {
            providers,
            restart_required: true,
            message,
        }
    }

    fn custom_mutation(
        &self,
        custom: &CustomProviderConfig,
        cfg: &Config,
        message: &str,
    ) -> Mutation {
        Mutation {
            provider: custom.id.clone(),
            account: cfg.oauth.account.trim().to_string(),
            label: custom.label.clone(),
            model: cfg.model.clone(),
            restart_required: true,
            message: message.to_string(),
        }
    }

    fn normalize_custom(request: CustomProviderRequest) -> CustomProviderConfig {
        CustomProviderConfig {
            id: request.id.trim().to_string(),
            label: request.label.trim().to_string(),
            api: request.api.trim().to_ascii_lowercase(),
            base_url: request.base_url.trim().trim_end_matches('/').to_string(),
            api_key_env: request.api_key_env.trim().to_string(),
            models: request
                .models
                .into_iter()
                .map(|model| h_agent_config::CustomModelConfig {
                    id: model.id.trim().to_string(),
                    name: model.name.trim().to_string(),
                })
                .collect(),
            auth: request.auth.trim().to_ascii_lowercase(),
            plugin: request.plugin.trim().to_string(),
        }
    }

    /// Validate the account name before it can become a file path. A named
    /// account and an explicit `oauth.tokenFile` cannot coexist: the explicit
    /// file is intentionally a single shared override.
    fn account(cfg: &Config, value: &str) -> Result<String, AdminError> {
        let account = value.trim().to_string();
        if account.is_empty() {
            return Ok(account);
        }
        if !cfg.oauth.token_file.trim().is_empty() {
            return Err(AdminError::bad(
                "oauth.tokenFile 未启用分账号；请先清空 tokenFile 再使用账号名",
            ));
        }
        if !h_agent_config::valid_account_name(&account) {
            return Err(AdminError::bad(
                "账号名只能是 1..=32 位 ASCII 字母、数字、'_' 或 '-'",
            ));
        }
        Ok(account)
    }

    fn mutation(&self, line: &SubscriptionLine, account: &str, cfg: &Config) -> Mutation {
        Mutation {
            provider: line.id.to_string(),
            account: account.to_string(),
            label: line.label.to_string(),
            model: cfg.model.clone(),
            restart_required: true,
            message: "已写入 config.json；重启 h-agent web 后才会使用新线路。".to_string(),
        }
    }
}

impl Admin for ProviderAdmin {
    fn select(&self, request: SelectRequest) -> Result<Mutation, AdminError> {
        let mut cfg = self.lock_config()?;
        let account = Self::account(&cfg, &request.account)?;
        let model = request.model.trim();
        if let Some(target) = subscription::find(&request.provider) {
            let target_cfg = Self::line_config(&cfg, target, &account);

            let Some(preset) = crate::oauth::stored_preset(&target_cfg)
                .map_err(|err| AdminError::internal(format!("read token file: {err}")))?
            else {
                return Err(AdminError::conflict(format!(
                    "{} 的{}还没有凭据：API-key 线路请先写 key，OAuth 线路请先登录",
                    target.label,
                    if account.is_empty() {
                        "默认账号".to_string()
                    } else {
                        format!("账号 {account} ")
                    }
                )));
            };
            if subscription::canonical_alias(&preset.to_ascii_lowercase())
                != subscription::canonical_alias(target.id)
            {
                return Err(AdminError::conflict(format!(
                    "{} 的 token 文件属于 {}；切换前请先为这条线路登录或写 key",
                    target.label, preset
                )));
            }

            let next = self
                .inner
                .patch_locked(&mut cfg, target.id, model, target.id, &account)
                .map_err(AdminError::internal)?;
            return Ok(self.mutation(target, &account, &next));
        }

        let custom = cfg
            .custom_provider(&request.provider)
            .cloned()
            .ok_or_else(|| {
                AdminError::bad(format!("unknown provider line: {}", request.provider))
            })?;
        if custom.auth.trim() != "plugin" && Self::custom_credential(&cfg, &custom) == "missing" {
            return Err(AdminError::conflict(format!(
                "{} 还没有凭据：先写 API key，或配置它引用的环境变量",
                custom.label
            )));
        }
        let next = self
            .inner
            .patch_locked(&mut cfg, &custom.id, model, &custom.id, &account)
            .map_err(AdminError::internal)?;
        Ok(self.custom_mutation(
            &custom,
            &next,
            "已写入 config.json；重启 h-agent web 后才会使用新的自定义平台。",
        ))
    }

    fn set_key(&self, request: KeyRequest) -> Result<Mutation, AdminError> {
        let key = request.key.trim();
        if key.is_empty() {
            return Err(AdminError::bad("API key 不能为空"));
        }
        if key.len() > 16_384 {
            return Err(AdminError::bad("API key 过长"));
        }
        if key.chars().any(|c| c.is_control()) {
            return Err(AdminError::bad("API key 不能包含控制字符"));
        }

        let mut cfg = self.lock_config()?;
        let account = Self::account(&cfg, &request.account)?;
        let model = request.model.trim();

        if let Some(target) = subscription::find(&request.provider) {
            if !target.is_api_key() {
                return Err(AdminError::conflict(format!(
                    "{} 使用浏览器登录，不接收 API key",
                    target.label
                )));
            }
            let target_cfg = Self::line_config(&cfg, target, &account);
            crate::oauth::save_api_key(&target_cfg, target.id, key)
                .map_err(|err| AdminError::internal(format!("store API key: {err}")))?;

            let next = match self
                .inner
                .patch_locked(&mut cfg, target.id, model, target.id, &account)
            {
                Ok(next) => next,
                Err(err) => {
                    return Err(AdminError::internal(format!(
                        "key 已写入，但 config.json 未更新：{err}"
                    )))
                }
            };
            return Ok(self.mutation(target, &account, &next));
        }

        let custom = cfg
            .custom_provider(&request.provider)
            .cloned()
            .ok_or_else(|| {
                AdminError::bad(format!("unknown provider line: {}", request.provider))
            })?;
        if custom.auth.trim() == "plugin" {
            return Err(AdminError::conflict(format!(
                "{} 的凭据由插件 {} 管理：请使用插件登录或账号管理，不要写入宿主 key",
                custom.label, custom.plugin
            )));
        }
        if !cfg.oauth.token_file.trim().is_empty() {
            return Err(AdminError::conflict(
                "oauth.tokenFile 是所有线路共用的一个文件；自定义平台需要独立凭据，请先清空 tokenFile",
            ));
        }
        let target_cfg = Self::custom_config(&cfg, &custom, &account);
        crate::oauth::save_custom_api_key(&target_cfg, &custom.id, key, &custom.base_url)
            .map_err(|err| AdminError::internal(format!("store API key: {err}")))?;

        let next = match self
            .inner
            .patch_locked(&mut cfg, &custom.id, model, &custom.id, &account)
        {
            Ok(next) => next,
            Err(err) => {
                return Err(AdminError::internal(format!(
                    "key 已写入，但 config.json 未更新：{err}"
                )))
            }
        };
        Ok(self.custom_mutation(
            &custom,
            &next,
            "已写入凭据与 config.json；重启 h-agent web 后才会使用新的自定义平台。",
        ))
    }

    fn begin_oauth(&self, request: OAuthRequest) -> Result<OAuthStart, AdminError> {
        let plugin_managed = self
            .lock_config()?
            .custom_provider(&request.provider)
            .cloned()
            .filter(|custom| custom.auth.trim() == "plugin");
        if let Some(custom) = plugin_managed {
            return self.begin_plugin_oauth(custom, request);
        }
        if self
            .lock_config()?
            .custom_provider(&request.provider)
            .is_some()
        {
            return Err(AdminError::conflict(
                "自定义平台使用 API key，不启动浏览器登录",
            ));
        }
        let target = subscription::find(&request.provider).ok_or_else(|| {
            AdminError::bad(format!("unknown provider line: {}", request.provider))
        })?;
        if target.is_api_key() {
            return Err(AdminError::conflict(format!(
                "{} 使用 API key，不启动浏览器登录",
                target.label
            )));
        }

        let cfg = self.lock_config()?;
        let account = Self::account(&cfg, &request.account)?;
        let start = StartLine::capture(&cfg);
        let target_cfg = Self::line_config(&cfg, target, &account);
        drop(cfg);
        let id = format!(
            "{}-{}",
            std::process::id(),
            self.inner.next.fetch_add(1, Ordering::Relaxed)
        );
        let status = Arc::new(Mutex::new(OAuthStatus {
            id: id.clone(),
            provider: target.id.to_string(),
            account: account.clone(),
            state: "starting".to_string(),
            url: String::new(),
            code: String::new(),
            message: "正在启动浏览器登录".to_string(),
        }));
        {
            let mut jobs = self
                .inner
                .jobs
                .lock()
                .map_err(|_| AdminError::internal("the login job lock is poisoned"))?;
            if jobs.values().any(|job| {
                job.lock()
                    .map(|state| {
                        state.provider == target.id
                            && state.account == account
                            && state.state != "done"
                            && state.state != "failed"
                    })
                    .unwrap_or(false)
            }) {
                return Err(AdminError::conflict(format!(
                    "{} 的{}已有一个登录在进行中",
                    target.label,
                    if account.is_empty() {
                        "默认账号".to_string()
                    } else {
                        format!("账号 {account} ")
                    }
                )));
            }
            jobs.insert(id.clone(), Arc::clone(&status));
        }

        let inner = Arc::clone(&self.inner);
        let provider = target.id.to_string();
        let target_line = *target;
        std::thread::spawn(move || {
            let mut sink = LineSink {
                pending: Vec::new(),
                status: Arc::clone(&status),
                provider: provider.clone(),
            };
            let result = crate::oauth::login_oauth(&target_cfg, &mut sink);
            let (state, message) = match result {
                Ok(token) => match inner.finish_oauth(&target_line, &token, &start) {
                    Ok(()) => (
                        "done",
                        "已登录并写入 config.json；重启 h-agent web 后生效。".to_string(),
                    ),
                    Err(err) => ("failed", err),
                },
                Err(message) => ("failed", message),
            };
            if let Ok(mut current) = status.lock() {
                current.state = state.to_string();
                current.message = message;
            }
        });

        Ok(OAuthStart {
            id,
            provider: target.id.to_string(),
            account,
            state: "starting".to_string(),
        })
    }

    fn oauth_status(&self, id: &str) -> Result<OAuthStatus, AdminError> {
        let jobs = self
            .inner
            .jobs
            .lock()
            .map_err(|_| AdminError::internal("the login job lock is poisoned"))?;
        let job = jobs
            .get(id)
            .ok_or_else(|| AdminError::not_found("no such browser login"))?;
        job.lock()
            .map(|status| status.clone())
            .map_err(|_| AdminError::internal("the login status lock is poisoned"))
    }

    fn custom_providers(&self) -> Result<CustomProvidersReply, AdminError> {
        let cfg = self.lock_config()?.clone();
        Ok(Self::custom_reply(
            &cfg,
            "自定义平台来自 config.json；切换后重启 h-agent web 才会重建客户端。".to_string(),
        ))
    }

    fn save_custom_provider(
        &self,
        request: CustomProviderRequest,
    ) -> Result<CustomProvidersReply, AdminError> {
        let mut custom = Self::normalize_custom(request);
        if custom.id.is_empty() {
            return Err(AdminError::bad("自定义平台需要 Provider ID"));
        }
        let mut cfg = self.lock_config()?;
        // Editing a plugin-managed platform from the generic settings form does
        // not send auth/plugin; keep the existing owner instead of silently
        // turning it into a host-keyed row (or failing validation on plugin).
        if custom.auth.is_empty() && custom.plugin.is_empty() {
            if let Some(existing) = cfg.custom_provider(&custom.id) {
                custom.auth = existing.auth.clone();
                custom.plugin = existing.plugin.clone();
            }
        }
        let mut candidate = cfg.clone();
        candidate
            .custom_providers
            .retain(|provider| provider.id != custom.id);
        candidate.custom_providers.push(custom.clone());
        candidate
            .validate()
            .map_err(|error| AdminError::bad(error.to_string()))?;

        let next =
            write_custom_provider(&self.inner.path, &custom).map_err(AdminError::internal)?;
        *cfg = next.clone();
        Ok(Self::custom_reply(
            &next,
            "自定义平台已写入 config.json；重启 h-agent web 后生效。".to_string(),
        ))
    }

    fn delete_custom_provider(&self, id: &str) -> Result<CustomProvidersReply, AdminError> {
        let id = id.trim();
        let mut cfg = self.lock_config()?;
        if cfg.provider.trim() == id {
            return Err(AdminError::conflict(
                "当前正在使用这个自定义平台，不能直接删除；先切换到别的线路",
            ));
        }
        let Some(custom) = cfg.custom_provider(id).cloned() else {
            return Err(AdminError::not_found(format!("没有这个自定义平台：{id}")));
        };
        let target = Self::custom_config(&cfg, &custom, "");
        let next = remove_custom_provider(&self.inner.path, id).map_err(AdminError::internal)?;
        // Delete the credential only after config committed: a failed file
        // write must not leave the platform pointing at a key that is gone.
        // `target` is built from the pre-delete config so token_paths still sees
        // the custom row and removes `<id>.json`, not the legacy file. An
        // explicit `oauth.tokenFile` is shared by every line, so it is never
        // removed here.
        let removed_credential = if custom.auth.trim() == "plugin" {
            false
        } else if cfg.oauth.token_file.trim().is_empty() {
            crate::oauth::remove_custom_api_key(&target, id).map_err(|error| {
                AdminError::internal(format!("remove custom credential: {error}"))
            })?;
            true
        } else {
            false
        };
        *cfg = next.clone();
        Ok(Self::custom_reply(
            &next,
            if removed_credential {
                "自定义平台及其凭据已删除。".to_string()
            } else {
                "自定义平台已删除；oauth.tokenFile 是共享凭据文件，未改动。".to_string()
            },
        ))
    }

    fn probe(&self, request: ProbeRequest) -> Result<ProbeReply, AdminError> {
        let cfg = self.lock_config()?.clone();
        let current = subscription::canonical_alias(cfg.provider.trim()).to_string();
        let requested = request.provider.trim();
        let provider = if requested.is_empty() {
            current.clone()
        } else {
            subscription::canonical_alias(&requested.to_ascii_lowercase()).to_string()
        };
        let line = if provider == current {
            None
        } else {
            subscription::find(&provider)
        };
        let custom = if provider == current {
            None
        } else {
            cfg.custom_provider(&provider).cloned()
        };
        if provider != current && line.is_none() && custom.is_none() {
            return Err(AdminError::bad(format!(
                "unknown provider line: {requested}"
            )));
        }
        let account = if request.account.trim().is_empty() {
            if line.is_none() && custom.is_none() {
                cfg.oauth.account.trim().to_string()
            } else {
                String::new()
            }
        } else {
            Self::account(&cfg, &request.account)?
        };
        let model = if request.model.trim().is_empty() {
            cfg.model.trim().to_string()
        } else {
            request.model.trim().to_string()
        };
        if model.is_empty() {
            return Err(AdminError::bad("no model configured for this probe"));
        }
        let mut target = if let Some(custom) = &custom {
            Self::custom_config(&cfg, custom, &account)
        } else if let Some(line) = line {
            Self::line_config(&cfg, line, &account)
        } else {
            cfg.clone()
        };
        target.provider = provider.clone();
        target.model = model.clone();
        target.oauth.account = account.clone();
        // A probe asks one line, not the operator's fallback chain: a healthy
        // backup answering while the named line is down would be a false pass.
        target.fallback.clear();

        let started = std::time::Instant::now();
        let reply = match crate::build_provider(&target) {
            Ok((client, _label)) => {
                let request = h_agent_llm::Request {
                    model: model.clone(),
                    messages: vec![h_agent_llm::Message::user("Reply with OK.")],
                    max_tokens: Some(1),
                    ..h_agent_llm::Request::default()
                };
                match client.stream(&request) {
                    Ok(_) => ProbeReply {
                        ok: true,
                        provider,
                        account,
                        model,
                        status: 200,
                        latency_ms: elapsed_ms(started),
                        message: "线路已响应".to_string(),
                    },
                    Err(error) => probe_failure(error, provider, account, model, started),
                }
            }
            Err(error) => ProbeReply {
                ok: false,
                provider,
                account,
                model,
                status: 0,
                latency_ms: elapsed_ms(started),
                message: format!("线路无法构建：{}", first_line(error.message())),
            },
        };
        Ok(reply)
    }

    fn catalog(&self, request: CatalogRequest) -> Result<CatalogReply, AdminError> {
        let cfg = self.lock_config()?.clone();
        let current = subscription::canonical_alias(cfg.provider.trim()).to_string();
        let requested = request.provider.trim();
        let provider = if requested.is_empty() {
            current.clone()
        } else {
            subscription::canonical_alias(&requested.to_ascii_lowercase()).to_string()
        };
        let line = if provider == current {
            None
        } else {
            subscription::find(&provider)
        };
        let custom = if provider == current {
            None
        } else {
            cfg.custom_provider(&provider).cloned()
        };
        if provider != current && line.is_none() && custom.is_none() {
            return Err(AdminError::bad(format!(
                "unknown provider line: {requested}"
            )));
        }
        let account = if request.account.trim().is_empty() {
            if line.is_none() && custom.is_none() {
                cfg.oauth.account.trim().to_string()
            } else {
                String::new()
            }
        } else {
            Self::account(&cfg, &request.account)?
        };
        let mut target = if let Some(custom) = &custom {
            Self::custom_config(&cfg, custom, &account)
        } else if let Some(line) = line {
            Self::line_config(&cfg, line, &account)
        } else {
            cfg.clone()
        };
        target.provider = provider.clone();
        target.oauth.account = account.clone();
        // A catalogue belongs to one line. Asking the fallback chain would let
        // a healthy backup answer while the named line is down.
        target.fallback.clear();

        let started = std::time::Instant::now();
        let client = match h_agent_llm::Client::new(crate::llm_options(&target)) {
            Ok(client) => client,
            Err(error) => return Ok(catalog_failure(provider, account, started, error)),
        };
        let configured = target.model.trim().to_string();
        let models = match client.list_models() {
            Ok(models) => models,
            Err(error) => return Ok(catalog_failure(provider, account, started, error)),
        };
        Ok(catalog_reply(
            provider,
            account,
            &configured,
            started,
            models,
        ))
    }

    /// Model discovery for a form that has not been saved yet. It builds a
    /// temporary in-memory line from the form's address/protocol/key and asks
    /// that endpoint for `/models`; nothing is written to `config.json` and the
    /// plaintext key only lives in this request's `Options`.
    fn catalog_draft(&self, request: DraftCatalogRequest) -> Result<CatalogReply, AdminError> {
        let mut cfg = self.lock_config()?.clone();
        let requested = request.provider.trim().to_ascii_lowercase();
        let requested_empty = requested.is_empty();
        let provider = if requested_empty {
            "draft".to_string()
        } else {
            requested
        };
        if provider.len() > 64
            || !provider
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err(AdminError::bad(
                "provider id must be 1-64 lowercase letters, digits, '-' or '_'",
            ));
        }

        let line = subscription::find(&provider);
        let existing = cfg.custom_provider(&provider).cloned();
        if line.is_none() && existing.is_none() && requested_empty {
            return Err(AdminError::bad(
                "a new platform needs a provider id, API address and protocol",
            ));
        }

        let api = if request.api.trim().is_empty() {
            existing
                .as_ref()
                .map(|provider| provider.api.clone())
                .or_else(|| line.map(|line| line.api.as_str().to_string()))
                .unwrap_or_default()
        } else {
            request.api.trim().to_ascii_lowercase()
        };
        if !matches!(api.as_str(), "openai" | "responses" | "anthropic") {
            return Err(AdminError::bad(
                "api must be openai, responses or anthropic",
            ));
        }

        let base_url = if request.base_url.trim().is_empty() {
            existing
                .as_ref()
                .map(|provider| provider.base_url.clone())
                .or_else(|| line.map(|line| line.base_url.to_string()))
                .unwrap_or_default()
        } else {
            request.base_url.trim().to_string()
        };
        if !valid_platform_url(&base_url) {
            return Err(AdminError::bad(
                "base URL must use https (or loopback for a local test server)",
            ));
        }

        let api_key_env = if request.api_key_env.trim().is_empty() {
            existing
                .as_ref()
                .map(|provider| provider.api_key_env.clone())
                .unwrap_or_default()
        } else {
            request.api_key_env.trim().to_string()
        };
        if !api_key_env.is_empty()
            && !api_key_env.chars().enumerate().all(|(index, c)| {
                c.is_ascii_alphabetic() || c == '_' || (index > 0 && c.is_ascii_digit())
            })
        {
            return Err(AdminError::bad(
                "credential environment variable is invalid",
            ));
        }

        // Reuse the real custom-platform runtime path: a temporary row carries
        // the form's endpoint/protocol, and its id lets the credential helper
        // fall back to an existing token file when the form leaves the key blank.
        // A plugin-managed row keeps its `auth`/`plugin` owner so "fetch models"
        // runs through providers/request/prepare instead of a direct,
        // unauthenticated call to the displayed base URL.
        let plugin_owner = existing
            .as_ref()
            .filter(|provider| provider.auth.trim() == "plugin")
            .map(|provider| provider.plugin.trim().to_string())
            .filter(|plugin| !plugin.is_empty());
        let draft = CustomProviderConfig {
            id: provider.clone(),
            label: existing
                .as_ref()
                .map(|provider| provider.label.clone())
                .or_else(|| line.map(|line| line.label.to_string()))
                .unwrap_or_else(|| "Draft platform".to_string()),
            api,
            base_url,
            api_key_env,
            models: Vec::new(),
            auth: if plugin_owner.is_some() {
                "plugin".to_string()
            } else {
                String::new()
            },
            plugin: plugin_owner.unwrap_or_default(),
        };
        cfg.custom_providers
            .retain(|platform| platform.id != provider);
        cfg.custom_providers.push(draft.clone());
        cfg.fallback.clear();
        let target = Self::custom_config(&cfg, &draft, "");

        let started = std::time::Instant::now();
        let mut options = crate::llm_options(&target);
        let key = request.key.trim().to_string();
        if !key.is_empty() {
            options.api_key_provider = Some(Arc::new(move || Ok(key.clone())));
        }
        let client = match h_agent_llm::Client::new(options) {
            Ok(client) => client,
            Err(error) => return Ok(catalog_failure(provider, String::new(), started, error)),
        };
        let models = match client.list_models() {
            Ok(models) => models,
            Err(error) => return Ok(catalog_failure(provider, String::new(), started, error)),
        };
        Ok(catalog_reply(provider, String::new(), "", started, models))
    }

    fn write_defaults(&self, request: DefaultsRequest) -> Result<DefaultsReply, AdminError> {
        let mut cfg = self.lock_config()?;
        let current_provider = subscription::canonical_alias(cfg.provider.trim()).to_string();
        let requested_provider = request.provider.trim();
        if !requested_provider.is_empty()
            && !current_provider.is_empty()
            && subscription::canonical_alias(&requested_provider.to_ascii_lowercase())
                != current_provider
        {
            return Err(AdminError::bad(format!(
                "生成默认值只能写给当前线路，而不是 {requested_provider}"
            )));
        }
        let model = if request.model.trim().is_empty() {
            cfg.model.trim().to_string()
        } else {
            request.model.trim().to_string()
        };
        if model.is_empty() {
            return Err(AdminError::bad(
                "还没有模型：先选择或填写一个模型，再保存生成默认值",
            ));
        }
        let effort = request.reasoning_effort.trim().to_string();
        if !effort.is_empty() {
            let api = crate::llm_options(&cfg).api;
            if !matches!(
                api,
                Some(
                    h_agent_llm::Api::OpenAi
                        | h_agent_llm::Api::Responses
                        | h_agent_llm::Api::Codex
                )
            ) {
                return Err(AdminError::bad(
                    "思考强度只对 OpenAI/Responses 协议生效；当前线路没有这个字段",
                ));
            }
        }
        let row = ModelDefaultConfig {
            model: model.clone(),
            temperature: request.temperature,
            top_p: request.top_p,
            max_output_tokens: request.max_output_tokens,
            reasoning_effort: effort,
        };
        let mut candidate = cfg.clone();
        candidate.set_model_default(row.clone());
        candidate.validate().map_err(|error| {
            AdminError::bad(format!("生成默认值未通过校验：{}", error.message()))
        })?;

        // Hold the same cross-process config lock the other writes use, then
        // commit through a temp file so a crash cannot leave half a document.
        let _write = self
            .inner
            .write_lock
            .lock()
            .map_err(|_| AdminError::internal("the provider write lock is poisoned"))?;
        let saved = write_model_defaults(&self.inner.path, &row)
            .map_err(|message| AdminError::internal(format!("保存生成默认值失败：{message}")))?;
        *cfg = saved;

        let defaults = ModelDefaults {
            temperature: row.temperature,
            top_p: row.top_p,
            max_output_tokens: row.max_output_tokens,
            reasoning_effort: row.reasoning_effort.clone(),
        };
        // Only the model the process is asking for decides the live level; a
        // row written for another model must not change this turn's request.
        let live_model = self
            .inner
            .runtime_model
            .lock()
            .map(|live| live.clone())
            .unwrap_or_default();
        if live_model.trim() == model {
            if let Ok(mut live) = self.inner.runtime_effort.lock() {
                *live = row.reasoning_effort.trim().to_string();
            }
        }
        self.inner.model_epoch.fetch_add(1, Ordering::SeqCst);
        let cleared = row.is_empty();
        Ok(DefaultsReply {
            provider: current_provider,
            model,
            defaults,
            restart_required: true,
            message: if cleared {
                "已清除这个模型的生成默认值；思考强度下一条消息生效，其余重启后生效".to_string()
            } else {
                "已保存这个模型的生成默认值；思考强度下一条消息生效，其余重启后生效".to_string()
            },
        })
    }

    /// Change the reasoning level for the running process.
    ///
    /// The level is also written as this model's saved default, so a restart
    /// comes back to the same choice. Temperature and the other generation
    /// defaults are preserved: this endpoint only owns one field.
    fn select_effort(&self, request: EffortRequest) -> Result<EffortReply, AdminError> {
        let effort = request.effort.trim().to_ascii_lowercase();
        if effort.len() > 32
            || effort
                .chars()
                .any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        {
            return Err(AdminError::bad(
                "思考强度只能是小写的档位名（字母、数字、-、_）",
            ));
        }
        let mut cfg = self.lock_config()?;
        if !effort.is_empty() {
            let api = crate::llm_options(&cfg).api;
            if !matches!(
                api,
                Some(
                    h_agent_llm::Api::OpenAi
                        | h_agent_llm::Api::Responses
                        | h_agent_llm::Api::Codex
                )
            ) {
                return Err(AdminError::bad(
                    "思考强度只对 OpenAI/Responses 协议生效；当前线路没有这个字段",
                ));
            }
        }
        let model = self
            .inner
            .runtime_model
            .lock()
            .map_err(|_| AdminError::internal("the runtime model lock is poisoned"))?
            .trim()
            .to_string();
        if model.is_empty() {
            return Err(AdminError::bad("还没有模型：先选择一个模型再改思考强度"));
        }
        let current = cfg.model_defaults_for(&model).cloned().unwrap_or_default();
        let row = ModelDefaultConfig {
            model: model.clone(),
            temperature: current.temperature,
            top_p: current.top_p,
            max_output_tokens: current.max_output_tokens,
            reasoning_effort: effort.clone(),
        };
        let _write = self
            .inner
            .write_lock
            .lock()
            .map_err(|_| AdminError::internal("the provider write lock is poisoned"))?;
        let saved = write_model_defaults(&self.inner.path, &row)
            .map_err(|message| AdminError::internal(format!("保存思考强度失败：{message}")))?;
        *cfg = saved;
        if let Ok(mut live) = self.inner.runtime_effort.lock() {
            *live = effort.clone();
        }
        // A resident host froze its options when it was built; bumping the
        // epoch makes the next turn rebuild one that carries the new level.
        self.inner.model_epoch.fetch_add(1, Ordering::SeqCst);
        Ok(EffortReply {
            model,
            effort: effort.clone(),
            applied: true,
            message: if effort.is_empty() {
                "已恢复提供商的默认思考强度；下一条消息生效".to_string()
            } else {
                format!("思考强度已改为 {effort}；下一条消息生效")
            },
        })
    }

    fn select_model(&self, model: &str) -> Result<ModelSwitchReply, AdminError> {
        let model = model.trim();
        if model.is_empty() {
            return Err(AdminError::bad("model must not be empty"));
        }
        if model.len() > 512 {
            return Err(AdminError::bad("model id is too long"));
        }
        let mut cfg = self.lock_config()?;
        let _write = self
            .inner
            .write_lock
            .lock()
            .map_err(|_| AdminError::internal("the provider write lock is poisoned"))?;
        let saved = write_model(&self.inner.path, model)
            .map_err(|message| AdminError::internal(format!("保存模型失败：{message}")))?;
        *cfg = saved;
        {
            let mut live = self
                .inner
                .runtime_model
                .lock()
                .map_err(|_| AdminError::internal("the runtime model lock is poisoned"))?;
            *live = model.to_string();
        }
        // The new model may carry its own saved level. Keeping the previous
        // model's level would send a level this model never declared.
        if let Ok(mut live) = self.inner.runtime_effort.lock() {
            *live = cfg
                .model_defaults_for(model)
                .map(|row| row.reasoning_effort.trim().to_string())
                .unwrap_or_default();
        }
        self.inner.model_epoch.fetch_add(1, Ordering::SeqCst);
        Ok(ModelSwitchReply {
            model: model.to_string(),
            runtime: true,
            message: format!("已切换到 {model}；下一条消息生效"),
        })
    }

    fn current_model(&self) -> Result<CurrentModelReply, AdminError> {
        let live = self
            .inner
            .runtime_model
            .lock()
            .map_err(|_| AdminError::internal("the runtime model lock is poisoned"))?;
        Ok(CurrentModelReply {
            model: live.clone(),
            runtime: true,
        })
    }

    fn live_effort(&self) -> Option<String> {
        self.inner
            .runtime_effort
            .lock()
            .ok()
            .map(|live| live.trim().to_string())
    }
}

impl ProviderAdmin {
    /// Delegate a provider's sign-in flow to the plugin that owns its credentials.
    /// `OAuthStatus.url`/`code` carry the plugin's verification link and user code;
    /// polling runs in the background and updates the same job map the built-in
    /// OAuth flow uses, so the existing `/api/providers/oauth/{id}` endpoint works.
    fn begin_plugin_oauth(
        &self,
        custom: CustomProviderConfig,
        request: OAuthRequest,
    ) -> Result<OAuthStart, AdminError> {
        let cfg = self.lock_config()?.clone();
        let plugin = custom.plugin.trim().to_string();
        let provider = custom.id.clone();
        let account = request.account.trim().to_string();
        let existing = {
            let jobs = self
                .inner
                .jobs
                .lock()
                .map_err(|_| AdminError::internal("the login job lock is poisoned"))?;
            jobs.values().any(|job| {
                job.lock()
                    .map(|state| {
                        state.provider == provider
                            && state.state != "done"
                            && state.state != "failed"
                    })
                    .unwrap_or(false)
            })
        };
        if existing {
            return Err(AdminError::conflict(format!(
                "{} 已有一个登录在进行中",
                custom.label
            )));
        }

        let host = crate::pluginprovider::load_plugin_host(&cfg, &plugin).map_err(|message| {
            AdminError::conflict(format!("启动插件 {plugin} 失败：{message}"))
        })?;
        let state = host
            .provider_auth_start(
                &plugin,
                &provider,
                (!account.is_empty()).then_some(account.as_str()),
            )
            .map_err(|error| {
                AdminError::conflict(format!(
                    "{} 启动插件登录失败：{} ({})",
                    custom.label,
                    error.message(),
                    error.code()
                ))
            })?;
        let id = format!(
            "{}-{}",
            std::process::id(),
            self.inner.next.fetch_add(1, Ordering::Relaxed)
        );
        let status = Arc::new(Mutex::new(OAuthStatus {
            id: id.clone(),
            provider: provider.clone(),
            account: if state.account.is_empty() {
                account.clone()
            } else {
                state.account.clone()
            },
            state: if state.state == "done" {
                "done"
            } else {
                "pending"
            }
            .to_string(),
            url: if state.verification_url.is_empty() {
                state.url.clone()
            } else {
                state.verification_url.clone()
            },
            code: state.user_code.clone(),
            message: state.message.clone(),
        }));
        {
            let mut jobs = self
                .inner
                .jobs
                .lock()
                .map_err(|_| AdminError::internal("the login job lock is poisoned"))?;
            jobs.insert(id.clone(), Arc::clone(&status));
        }
        if state.state != "done" {
            let flow_id = state.flow_id.clone();
            let interval_ms = state.poll_interval_ms.clamp(500, 10_000);
            let expires_in = if state.expires_in == 0 {
                900
            } else {
                state.expires_in
            };
            let provider_for_job = provider.clone();
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_secs(expires_in.min(1800));
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(interval_ms));
                    if std::time::Instant::now() > deadline {
                        if let Ok(mut current) = status.lock() {
                            current.state = "failed".to_string();
                            current.message = "登录已超时，请重新开始".to_string();
                        }
                        break;
                    }
                    match host.provider_auth_poll(&plugin, &provider_for_job, &flow_id) {
                        Ok(next) => {
                            if let Ok(mut current) = status.lock() {
                                if !next.account.is_empty() {
                                    current.account = next.account.clone();
                                }
                                if !next.verification_url.is_empty() {
                                    current.url = next.verification_url.clone();
                                } else if !next.url.is_empty() {
                                    current.url = next.url.clone();
                                }
                                if !next.user_code.is_empty() {
                                    current.code = next.user_code.clone();
                                }
                                if !next.message.is_empty() {
                                    current.message = next.message.clone();
                                }
                                current.state = next.state.clone();
                                if next.state == "done" && current.message.is_empty() {
                                    current.message =
                                        "已登录；插件已保存凭据，重启 h-agent web 后生效。"
                                            .to_string();
                                }
                            }
                            if next.state != "pending" {
                                break;
                            }
                        }
                        Err(error) => {
                            if let Ok(mut current) = status.lock() {
                                current.state = "failed".to_string();
                                current.message = format!("插件登录轮询失败：{}", error.message());
                            }
                            break;
                        }
                    }
                }
            });
        }
        Ok(OAuthStart {
            id,
            provider,
            account: if state.account.is_empty() {
                account
            } else {
                state.account
            },
            state: "pending".to_string(),
        })
    }
}

fn elapsed_ms(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// One line for an operator, never the provider's body. The body can echo a
/// prompt, a header or a key fragment; the status and the error kind are the
/// only facts this panel needs.
fn probe_failure(
    error: h_agent_core::Error,
    provider: String,
    account: String,
    model: String,
    started: std::time::Instant,
) -> ProbeReply {
    // The public reply stays one line: a provider body can echo a prompt or a
    // key fragment. A maintainer chasing a transport failure on a hosted runner
    // can ask for the underlying error on stderr without changing the API.
    if std::env::var_os("H_AGENT_PROBE_DEBUG").is_some() {
        eprintln!(
            "provider probe failed: provider={provider} model={model} kind={:?} message={}",
            error.kind(),
            first_line(error.message())
        );
    }
    let status = h_agent_llm::provider_error(&error)
        .map(|provider| provider.status)
        .unwrap_or(0);
    let message = if status > 0 {
        format!("上游返回 HTTP {status}")
    } else {
        match error.kind() {
            h_agent_core::ErrorKind::Io => "连接失败；检查端点与网络".to_string(),
            h_agent_core::ErrorKind::Invalid => "线路配置无效".to_string(),
            h_agent_core::ErrorKind::Json => "上游返回了无法解析的响应".to_string(),
            _ => "请求失败".to_string(),
        }
    };
    ProbeReply {
        ok: false,
        provider,
        account,
        model,
        status,
        latency_ms: elapsed_ms(started),
        message,
    }
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").trim().to_string()
}

/// Convert the client's discovered rows into the wire shape, with the running
/// model first and stable id order behind it. Used by both the saved-line
/// catalogue and the unsaved-form catalogue so they cannot drift.
fn catalog_reply(
    provider: String,
    account: String,
    configured: &str,
    started: std::time::Instant,
    models: Vec<h_agent_llm::ModelInfo>,
) -> CatalogReply {
    let mut rows: Vec<CatalogModel> = models
        .into_iter()
        .map(|model| CatalogModel {
            configured: !configured.is_empty() && model.id == configured,
            id: model.id,
            name: model.name,
            context_window_tokens: model.context_window,
            max_output_tokens: model.max_output_tokens,
            reasoning: model.reasoning,
            reasoning_efforts: model.reasoning_efforts,
            capabilities: model.capabilities,
        })
        .collect();
    rows.sort_by(|left, right| {
        right.configured.cmp(&left.configured).then_with(|| {
            left.id
                .to_ascii_lowercase()
                .cmp(&right.id.to_ascii_lowercase())
        })
    });
    let truncated = rows.len() >= 500;
    let count = rows.len();
    CatalogReply {
        ok: true,
        provider,
        account,
        status: 200,
        latency_ms: elapsed_ms(started),
        models: rows,
        truncated,
        message: if count == 0 {
            "上游返回了 0 个模型".to_string()
        } else {
            format!("已从上游获取 {count} 个模型")
        },
    }
}

/// The same address rule as `CustomProviderConfig::validate`: HTTPS, or HTTP
/// only for a loopback test server. Discovery must not become a side door for
/// sending a key to an arbitrary plaintext host.
fn valid_platform_url(value: &str) -> bool {
    let url = value.trim();
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost")
}

/// The same bounded diagnosis as a probe, for a catalogue request. `status` is
/// the upstream HTTP status when there was one; the provider body is never
/// echoed because it can contain an endpoint or an echoed key fragment.
fn catalog_failure(
    provider: String,
    account: String,
    started: std::time::Instant,
    error: h_agent_core::Error,
) -> CatalogReply {
    if std::env::var_os("H_AGENT_PROBE_DEBUG").is_some() {
        eprintln!(
            "provider catalogue failed: provider={provider} kind={:?} message={}",
            error.kind(),
            first_line(error.message())
        );
    }
    let status = h_agent_llm::provider_error(&error)
        .map(|provider| provider.status)
        .unwrap_or(0);
    let message = if status > 0 {
        format!("上游返回 HTTP {status}")
    } else {
        match error.kind() {
            h_agent_core::ErrorKind::Io => "连接失败；检查端点与网络".to_string(),
            h_agent_core::ErrorKind::Invalid => "线路配置无效".to_string(),
            h_agent_core::ErrorKind::Json => "上游返回了无法解析的模型目录".to_string(),
            _ => "获取模型目录失败".to_string(),
        }
    };
    CatalogReply {
        ok: false,
        provider,
        account,
        status,
        latency_ms: elapsed_ms(started),
        models: Vec::new(),
        truncated: false,
        message,
    }
}

/// Parse the login program's human lines into pollable state. It only keeps
/// `open:` and `code:`; everything else is discarded, so a token accidentally
/// printed by a provider cannot be echoed through the status route.
struct LineSink {
    pending: Vec<u8>,
    status: Arc<Mutex<OAuthStatus>>,
    provider: String,
}

impl LineSink {
    fn line(&mut self, line: &str) {
        let line = line.trim();
        let Ok(mut status) = self.status.lock() else {
            return;
        };
        if status.provider.is_empty() {
            status.provider = self.provider.clone();
        }
        if let Some(url) = line.strip_prefix("open:") {
            status.url = url.trim().to_string();
            status.state = "waiting".to_string();
            status.message = "等待浏览器授权".to_string();
        } else if let Some(code) = line.strip_prefix("code:") {
            status.code = code.trim().to_string();
            status.state = "waiting".to_string();
            status.message = "等待浏览器授权".to_string();
        }
    }
}

impl Write for LineSink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(data);
        while let Some(pos) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(&self.pending[..pos]).into_owned();
            self.pending.drain(..=pos);
            self.line(&line);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Take the OS lock shared by every process that writes this `config.json`.
///
/// The in-process `write_lock` only serialises threads in one `h-agent` process.
/// Two processes patching different fields used to read the same old JSON and
/// let the later rename erase the earlier field. `File::lock` is advisory and
/// released when the handle drops (including on a crash), which is the same
/// pattern the OAuth token writer already uses.
fn lock_config(path: &Path) -> Result<fs::File, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let lock_path = path.with_extension("json.lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|err| format!("open {}: {err}", lock_path.display()))?;
    file.lock()
        .map_err(|err| format!("lock {}: {err}", lock_path.display()))?;
    Ok(file)
}

/// Insert or replace one custom platform in `config.json`.
///
/// The write is confined to the `customProviders` array; provider selection,
/// model, OAuth and every unrelated key are preserved. `commit_config` runs the
/// full loader and validation, so a bad id, URL or empty model list never
/// reaches the file.
pub(crate) fn write_custom_provider(
    path: &Path,
    custom: &CustomProviderConfig,
) -> Result<Config, String> {
    let _lock = lock_config(path)?;
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => b"{}".to_vec(),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let mut root: Value =
        serde_json::from_slice(&raw).map_err(|err| format!("parse {}: {err}", path.display()))?;
    let object = root
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", path.display()))?;
    let providers = object
        .entry("customProviders".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let providers = providers
        .as_array_mut()
        .ok_or_else(|| "customProviders in config.json is not an array".to_string())?;
    providers.retain(|row| {
        row.get("id").and_then(Value::as_str).map(str::trim) != Some(custom.id.as_str())
    });
    let models = custom
        .models
        .iter()
        .map(|model| {
            serde_json::json!({
                "id": model.id,
                "name": model.name,
            })
        })
        .collect::<Vec<_>>();
    let mut row = serde_json::json!({
        "id": custom.id,
        "label": custom.label,
        "api": custom.api,
        "baseUrl": custom.base_url,
        "apiKeyEnv": custom.api_key_env,
        "models": models,
    });
    // Plugin-managed credentials are part of the platform definition: the
    // host needs the owner name on every restart to reach the plugin's
    // `providers/request/prepare` instead of looking for a host token file.
    if !custom.auth.trim().is_empty() {
        row["auth"] = Value::String(custom.auth.trim().to_string());
    }
    if !custom.plugin.trim().is_empty() {
        row["plugin"] = Value::String(custom.plugin.trim().to_string());
    }
    providers.push(row);
    commit_config(path, &root)
}

/// Remove one custom platform from `config.json`. The credential is removed by
/// the caller after this commit succeeds.
fn remove_custom_provider(path: &Path, id: &str) -> Result<Config, String> {
    let _lock = lock_config(path)?;
    let raw = fs::read(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let mut root: Value =
        serde_json::from_slice(&raw).map_err(|err| format!("parse {}: {err}", path.display()))?;
    let object = root
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", path.display()))?;
    if let Some(providers) = object
        .get_mut("customProviders")
        .and_then(Value::as_array_mut)
    {
        providers.retain(|row| row.get("id").and_then(Value::as_str).map(str::trim) != Some(id));
    }
    commit_config(path, &root)
}

/// Patch and atomically replace `config.json`, preserving every field this
/// module does not own. The temporary file is validated by the same `Config`
/// loader the next process will use; only then is the old file replaced.
fn write_config(
    path: &Path,
    provider: &str,
    model: &str,
    oauth_preset: &str,
    account: &str,
) -> Result<Config, String> {
    // Hold the cross-process lock across read, patch, validate and rename.
    let _lock = lock_config(path)?;
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => b"{}".to_vec(),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let mut root: Value =
        serde_json::from_slice(&raw).map_err(|err| format!("parse {}: {err}", path.display()))?;
    let object = root
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", path.display()))?;
    object.insert("provider".to_string(), Value::String(provider.to_string()));
    if !model.trim().is_empty() {
        object.insert("model".to_string(), Value::String(model.trim().to_string()));
    }
    object.insert("baseUrl".to_string(), Value::String(String::new()));

    let oauth = object
        .entry("oauth".to_string())
        .or_insert_with(|| Value::Object(Default::default()));
    let oauth = oauth
        .as_object_mut()
        .ok_or_else(|| "oauth in config.json is not an object".to_string())?;
    for field in PRESET_FIELDS {
        oauth.remove(*field);
    }
    oauth.insert(
        "preset".to_string(),
        Value::String(oauth_preset.to_string()),
    );
    if account.trim().is_empty() {
        oauth.remove("account");
    } else {
        oauth.insert(
            "account".to_string(),
            Value::String(account.trim().to_string()),
        );
    }

    commit_config(path, &root)
}

/// Patch only `model`. This is the live model switch: it leaves the provider,
/// endpoint, OAuth preset and every other key alone, then commits through the
/// same validated temp-file path as the other writes.
fn write_model(path: &Path, model: &str) -> Result<Config, String> {
    let _lock = lock_config(path)?;
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => b"{}".to_vec(),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let mut root: Value =
        serde_json::from_slice(&raw).map_err(|err| format!("parse {}: {err}", path.display()))?;
    let object = root
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", path.display()))?;
    object.insert("model".to_string(), Value::String(model.trim().to_string()));
    commit_config(path, &root)
}

/// Patch only `modelDefaults` for one model. Every other key, including the
/// currently selected provider and endpoint, is preserved byte-for-byte as far
/// as `serde_json` round-tripping allows. An all-empty row deletes that model's
/// entry instead of writing a no-op object.
fn write_model_defaults(path: &Path, row: &ModelDefaultConfig) -> Result<Config, String> {
    let _lock = lock_config(path)?;
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => b"{}".to_vec(),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let mut root: Value =
        serde_json::from_slice(&raw).map_err(|err| format!("parse {}: {err}", path.display()))?;
    let object = root
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", path.display()))?;
    let rows = object
        .entry("modelDefaults".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let rows = rows
        .as_array_mut()
        .ok_or_else(|| "modelDefaults in config.json is not an array".to_string())?;
    let model = row.model.trim();
    rows.retain(|entry| {
        entry
            .get("model")
            .and_then(Value::as_str)
            .map(|value| value.trim() != model)
            .unwrap_or(true)
    });
    if !row.is_empty() {
        let mut encoded =
            serde_json::to_value(row).map_err(|err| format!("encode model defaults: {err}"))?;
        if let Some(object) = encoded.as_object_mut() {
            object.insert("model".to_string(), Value::String(model.to_string()));
        }
        rows.push(encoded);
    }
    if rows.is_empty() {
        object.remove("modelDefaults");
    }
    commit_config(path, &root)
}

/// Validate and atomically replace `config.json` from an already-patched root.
/// The caller holds the cross-process lock.
fn commit_config(path: &Path, root: &Value) -> Result<Config, String> {
    let encoded = serde_json::to_vec_pretty(root).map_err(|err| format!("encode config: {err}"))?;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    {
        let mut temp_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|err| format!("create {}: {err}", temp.display()))?;
        temp_file
            .write_all(&encoded)
            .map_err(|err| format!("write {}: {err}", temp.display()))?;
        // The rename is the commit point. Without this the name can point at
        // bytes the filesystem has not been told about.
        temp_file
            .sync_all()
            .map_err(|err| format!("sync {}: {err}", temp.display()))?;
    }
    let loaded = Config::load(&temp).map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("validate {}: {err}", temp.display())
    })?;
    loaded.validate().map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("validate {}: {err}", temp.display())
    })?;
    if path.exists() {
        let backup = path.with_extension("json.bak");
        fs::copy(path, &backup).map_err(|err| format!("backup {}: {err}", backup.display()))?;
    }
    fs::rename(&temp, path).map_err(|err| format!("replace {}: {err}", path.display()))?;
    Config::load(path).map_err(|err| format!("reload {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-provider-admin-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_initial(dir: &Path) -> (PathBuf, Config) {
        let path = dir.join("config.json");
        let raw = json!({
            "provider": "openai",
            "model": "old-model",
            "baseUrl": "https://old.example/v1",
            "dataDir": dir.to_string_lossy(),
            "unknown": { "keep": true },
            "oauth": {
                "preset": "anthropic",
                "clientId": "stale-client",
                "authorizeUrl": "https://old.example/authorize",
                "tokenFile": "custom-token.json",
                "region": "intl"
            }
        });
        fs::write(&path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();
        let cfg = Config::load(&path).unwrap();
        (path, cfg)
    }

    #[test]
    fn a_custom_platform_keeps_its_key_out_of_config_and_uses_its_own_token_file() {
        let dir = temp_dir("custom-platform");
        let path = dir.join("config.json");
        fs::write(
            &path,
            serde_json::to_vec_pretty(&json!({
                "provider": "openai",
                "model": "old-model",
                "dataDir": dir.to_string_lossy(),
            }))
            .unwrap(),
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        let admin = ProviderAdmin::new(path.clone(), cfg);

        let reply = admin
            .save_custom_provider(CustomProviderRequest {
                id: "company-gateway".into(),
                label: "公司网关".into(),
                api: "openai".into(),
                base_url: "https://gateway.example.com/v1".into(),
                api_key_env: String::new(),
                models: vec![CustomModel {
                    id: "deepseek-chat".into(),
                    name: "DeepSeek Chat".into(),
                }],
                auth: String::new(),
                plugin: String::new(),
            })
            .unwrap();
        assert_eq!(reply.providers.len(), 1);
        assert_eq!(reply.providers[0].id, "company-gateway");
        assert_eq!(reply.providers[0].credential, "missing");

        admin
            .set_key(KeyRequest {
                provider: "company-gateway".into(),
                account: String::new(),
                key: "custom-secret-key".into(),
                model: "deepseek-chat".into(),
            })
            .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let text = serde_json::to_string(&saved).unwrap();
        assert!(!text.contains("custom-secret-key"));
        assert_eq!(saved["provider"], "company-gateway");
        assert_eq!(saved["customProviders"][0]["id"], "company-gateway");

        let token = dir.join("oauth").join("company-gateway.json");
        assert!(
            token.exists(),
            "a custom platform writes its own token file"
        );
        let after_key = Config::load(&path).unwrap();
        assert_eq!(
            crate::oauth::stored_preset(&after_key).unwrap().as_deref(),
            Some("company-gateway")
        );

        let err = admin
            .delete_custom_provider("company-gateway")
            .expect_err("the current platform cannot be deleted");
        assert!(err.message.contains("当前"), "{}", err.message);

        // Move the active line back to a built-in one, then delete the platform.
        let mut next = Config::load(&path).unwrap();
        next.provider = "openai".into();
        next.oauth.preset.clear();
        fs::write(&path, serde_json::to_vec_pretty(&next).unwrap()).unwrap();
        let admin = ProviderAdmin::new(path.clone(), next);
        let reply = admin.delete_custom_provider("company-gateway").unwrap();
        assert!(reply.providers.is_empty());
        assert!(!token.exists(), "deleting the platform removes its token");
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["customProviders"].as_array().unwrap().len(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn two_custom_platforms_keep_separate_token_files() {
        let dir = temp_dir("custom-two-keys");
        let path = dir.join("config.json");
        fs::write(
            &path,
            serde_json::to_vec_pretty(&json!({
                "provider": "openai",
                "model": "m",
                "dataDir": dir.to_string_lossy(),
            }))
            .unwrap(),
        )
        .unwrap();
        let admin = ProviderAdmin::new(path.clone(), Config::load(&path).unwrap());
        for id in ["gateway-a", "gateway-b"] {
            admin
                .save_custom_provider(CustomProviderRequest {
                    id: id.into(),
                    label: id.into(),
                    api: "openai".into(),
                    base_url: format!("https://{id}.example.com/v1"),
                    api_key_env: String::new(),
                    models: vec![CustomModel {
                        id: "m".into(),
                        name: String::new(),
                    }],
                    auth: String::new(),
                    plugin: String::new(),
                })
                .unwrap();
            admin
                .set_key(KeyRequest {
                    provider: id.into(),
                    account: String::new(),
                    key: format!("{id}-secret"),
                    model: "m".into(),
                })
                .unwrap();
        }
        for id in ["gateway-a", "gateway-b"] {
            let token = dir.join("oauth").join(format!("{id}.json"));
            assert!(token.exists(), "{id} must own its token file");
            let mut cfg = Config::load(&path).unwrap();
            cfg.provider = id.into();
            cfg.oauth.preset = id.into();
            assert_eq!(
                crate::oauth::stored_preset(&cfg).unwrap().as_deref(),
                Some(id),
                "{id} must read back its own preset"
            );
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("gateway-a-secret"));
        assert!(!text.contains("gateway-b-secret"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_key_is_rejected_before_any_file_is_touched() {
        let dir = temp_dir("key-shape");
        let (path, cfg) = write_initial(&dir);
        let admin = ProviderAdmin::new(path.clone(), cfg);
        for key in [String::new(), "x".repeat(16_385), "line\nbreak".to_string()] {
            let error = admin
                .set_key(KeyRequest {
                    provider: "glm-coding-plan-key".into(),
                    account: String::new(),
                    key,
                    model: String::new(),
                })
                .expect_err("bad key must be refused");
            assert_eq!(
                error.kind,
                h_agent_server::providers_route::AdminErrorKind::BadRequest
            );
        }
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["provider"], "openai", "config must not be patched");
        assert!(!path.with_extension("json.bak").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_invalid_or_explicit_file_account_is_rejected_before_writing() {
        let dir = temp_dir("account-shape");
        let shape_path = dir.join("shape.json");
        let line = "glm-coding-plan-key";
        let raw = json!({
            "provider": line,
            "dataDir": dir.to_string_lossy(),
            "oauth": { "preset": line }
        });
        fs::write(&shape_path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();
        let shape_cfg = Config::load(&shape_path).expect("shape config");
        let shape_admin = ProviderAdmin::new(shape_path.clone(), shape_cfg);
        let error = shape_admin
            .set_key(KeyRequest {
                provider: line.into(),
                account: "../escape".into(),
                key: "key".into(),
                model: String::new(),
            })
            .expect_err("path-like account");
        assert_eq!(
            error.kind,
            h_agent_server::providers_route::AdminErrorKind::BadRequest
        );
        assert!(!shape_path.with_extension("json.bak").exists());
        assert!(!dir.join("oauth").join(format!("{line}.json")).exists());

        let (path, cfg) = write_initial(&dir);
        let admin = ProviderAdmin::new(path.clone(), cfg);
        let error = admin
            .set_key(KeyRequest {
                provider: line.into(),
                account: "work".into(),
                key: "key".into(),
                model: String::new(),
            })
            .expect_err("tokenFile cannot be combined with account");
        assert_eq!(
            error.kind,
            h_agent_server::providers_route::AdminErrorKind::BadRequest
        );
        assert!(error.message.contains("tokenFile"), "{}", error.message);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn plugin_managed_platform_keeps_its_owner_across_sync_and_generic_edit() {
        let dir = temp_dir("plugin-owner");
        let path = dir.join("config.json");
        fs::write(
            &path,
            serde_json::to_vec_pretty(&json!({
                "provider": "openai",
                "model": "m",
                "dataDir": dir.to_string_lossy(),
            }))
            .unwrap(),
        )
        .unwrap();
        let admin = ProviderAdmin::new(path.clone(), Config::load(&path).unwrap());
        let request = |auth: &str, plugin: &str, label: &str| CustomProviderRequest {
            id: "subscription-hub__copilot".into(),
            label: label.into(),
            api: "openai".into(),
            base_url: "https://api.example.com/v1".into(),
            api_key_env: String::new(),
            models: vec![CustomModel {
                id: "mock-model".into(),
                name: "mock-model".into(),
            }],
            auth: auth.into(),
            plugin: plugin.into(),
        };
        let reply = admin
            .save_custom_provider(request("plugin", "subscription-hub", "Copilot"))
            .unwrap();
        assert_eq!(reply.providers[0].credential, "plugin");
        assert_eq!(reply.providers[0].auth, "plugin");
        assert_eq!(reply.providers[0].plugin, "subscription-hub");
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["customProviders"][0]["auth"], "plugin");
        assert_eq!(saved["customProviders"][0]["plugin"], "subscription-hub");

        // The generic edit form does not send auth/plugin; saving it must not
        // strip the plugin owner or turn the row into host-keyed.
        let reply = admin
            .save_custom_provider(request("", "", "Copilot renamed"))
            .unwrap();
        assert_eq!(reply.providers[0].label, "Copilot renamed");
        assert_eq!(reply.providers[0].credential, "plugin");
        assert_eq!(reply.providers[0].plugin, "subscription-hub");
        let error = admin
            .set_key(KeyRequest {
                provider: "subscription-hub__copilot".into(),
                account: String::new(),
                key: "must-not-be-written".into(),
                model: "mock-model".into(),
            })
            .expect_err("plugin-managed rows reject host key writes");
        assert!(error.message.contains("plugin") || error.message.contains("插件"));
        let _ = fs::remove_dir_all(dir);
    }
}
