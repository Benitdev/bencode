//! Local model discovery for Bots. A Bot can ask before it has a project.
//! A launch prefers the destination project’s account when it offers the model.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::Context;
use serde_json::{Value, json};

use super::{AppCall, BenCodeApp, Caller};
use crate::app::model_catalog::CatalogProbe;
use crate::harness::accounts::{ProviderAccount, supports_accounts};
use crate::harness::catalog::{self, ModelOption};
use crate::harness::{ALL_HARNESSES, HarnessKind};

struct AccountCatalog {
    account: ProviderAccount,
    projects: Vec<String>,
    models: Arc<[ModelOption]>,
    reported: bool,
    refreshing: bool,
}

impl BenCodeApp {
    pub(crate) fn bot_model_accounts(&self, kind: HarnessKind) -> Vec<ProviderAccount> {
        self.provider_accounts(kind.id())
            .into_iter()
            .filter(|a| a.is_default() || supports_accounts(kind.id()))
            .collect()
    }

    pub(crate) fn refresh_bot_catalogs(
        &mut self,
        kinds: impl IntoIterator<Item = HarnessKind>,
        cx: &mut Context<Self>,
    ) -> Vec<tokio::sync::watch::Receiver<()>> {
        let mut pending = Vec::new();
        for kind in kinds {
            for account in self.bot_model_accounts(kind) {
                self.refresh_model_catalog_for(kind, &account.id, cx);
                if !catalog::has_account_models(kind, Some(&account.id))
                    && let Some(CatalogProbe::Running(done)) =
                        self.catalog_probes.get(&(kind, account.id))
                {
                    pending.push(done.subscribe());
                }
            }
        }
        pending
    }

    pub(crate) async fn wait_for_bot_catalogs(
        pending: Vec<tokio::sync::watch::Receiver<()>>,
        executor: gpui::BackgroundExecutor,
    ) {
        // Stay within the app CLI's 35-second reply timeout on cold accounts.
        tokio::select! {
            _ = async {
                for mut probe in pending {
                    let _ = probe.changed().await;
                }
            } => {}
            _ = executor.timer(Duration::from_secs(20)) => {}
        }
    }

    pub(super) fn list_bot_models(
        &mut self,
        caller: Caller,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let pending = self.refresh_bot_catalogs(ALL_HARNESSES, cx);
        if pending.is_empty() {
            call.answer(self.bot_models_listing(&caller.bot));
            return;
        }
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            Self::wait_for_bot_catalogs(pending, executor).await;
            if let Err(err) = this.update(cx, |app, _| {
                call.answer(app.bot_models_listing(&caller.bot))
            }) {
                log::debug!("Bot model listing after app drop: {err:#}");
            }
        })
        .detach();
    }

    fn bot_models_listing(&self, bot: &str) -> Value {
        let projects = self
            .bot(bot)
            .map(|b| b.projects.as_slice())
            .unwrap_or_default();
        let harnesses: Vec<_> = ALL_HARNESSES
            .into_iter()
            .map(|kind| {
                let available = self
                    .harnesses
                    .iter()
                    .any(|h| h.id == kind.id() && h.available);
                let mut projects_by_account = HashMap::<String, Vec<String>>::new();
                for project in projects.iter().filter(|p| !crate::remote::is_remote(p)) {
                    projects_by_account
                        .entry(self.project_account_id(kind, project))
                        .or_default()
                        .push(project.clone());
                }
                let catalogs = self
                    .bot_model_accounts(kind)
                    .into_iter()
                    .map(|account| AccountCatalog {
                        projects: projects_by_account.remove(&account.id).unwrap_or_default(),
                        models: catalog::models_for_account(kind, Some(&account.id)),
                        reported: catalog::has_account_models(kind, Some(&account.id)),
                        refreshing: matches!(
                            self.catalog_probes.get(&(kind, account.id.clone())),
                            Some(CatalogProbe::Running(_))
                        ),
                        account,
                    })
                    .collect::<Vec<_>>();
                harness_listing(kind, available, &catalogs)
            })
            .collect();
        let modes: Vec<_> = crate::ui::composer::permission_modes()
            .iter()
            .map(|(mode, label, hint, _)| json!({ "id": mode.id(), "label": label, "description": hint }))
            .collect();
        json!({ "runtimeModes": modes, "harnesses": harnesses })
    }
}

fn harness_listing(kind: HarnessKind, available: bool, catalogs: &[AccountCatalog]) -> Value {
    let mut accounts = Vec::new();
    let mut variants: Vec<(&ModelOption, Vec<&str>)> = Vec::new();
    let mut by_id: HashMap<&str, Vec<usize>> = HashMap::new();
    for catalog in catalogs {
        let account = &catalog.account;
        accounts.push(json!({
            "id": account.id, "label": account.label, "projects": catalog.projects,
            "catalogSource": if catalog.reported { "reported" } else { "builtIn" },
            "refreshing": catalog.refreshing,
        }));
        for model in catalog.models.iter() {
            // Two profiles may offer the same ID with different effort levels.
            let indices = by_id.entry(&model.key).or_default();
            if let Some(&index) = indices.iter().find(|&&i| variants[i].0 == model) {
                variants[index].1.push(&account.id);
            } else {
                indices.push(variants.len());
                variants.push((model, vec![&account.id]));
            }
        }
    }
    let models: Vec<_> = variants
        .into_iter()
        .map(|(model, account_ids)| {
            let settings: Vec<_> = model
                .settings
                .iter()
                .map(|setting| {
                    let options: Vec<_> = setting
                        .options
                        .iter()
                        .map(|(value, label)| json!({ "value": value, "label": label }))
                        .collect();
                    json!({
                        "id": setting.id, "label": setting.label,
                        "default": setting.default, "options": options,
                    })
                })
                .collect();
            json!({
                "id": model.key, "name": model.label,
                "settings": settings, "accountIds": account_ids,
            })
        })
        .collect();
    json!({ "id": kind.id(), "available": available, "models": models, "accounts": accounts })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::catalog::ModelSetting;

    #[test]
    fn bot_lists_account_only_models_and_preserves_account_specific_settings() {
        let kind = HarnessKind::Codex;
        let model = |name: &str| ModelOption {
            key: format!("codex:{name}"),
            label: name.into(),
            harness: kind,
            native: name.into(),
            provider: None,
            settings: vec![],
        };
        let mut extra_effort = model("shared");
        extra_effort.settings.push(ModelSetting::select(
            "effort",
            "Effort",
            "high",
            &[("high", "High")],
        ));
        let account = |id: &str, projects: Vec<String>, models: Vec<ModelOption>| AccountCatalog {
            account: ProviderAccount {
                id: id.into(),
                label: id.into(),
                provider: kind.id().into(),
            },
            projects,
            models: models.into(),
            reported: true,
            refreshing: false,
        };
        let catalogs = [
            account("default", vec![], vec![model("shared")]),
            account(
                "work",
                vec!["/repo".into()],
                vec![model("shared"), model("sol")],
            ),
            account("personal", vec![], vec![extra_effort]),
        ];
        let value = harness_listing(kind, true, &catalogs);
        let models = value["models"].as_array().unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(models[0]["accountIds"], json!(["default", "work"]));
        assert_eq!(models[1]["id"], "codex:sol");
        assert_eq!(models[1]["accountIds"], json!(["work"]));
        assert_eq!(models[2]["accountIds"], json!(["personal"]));
        assert_eq!(models[2]["settings"][0]["options"][0]["value"], "high");
        assert_eq!(value["accounts"][1]["projects"], json!(["/repo"]));
    }
}
