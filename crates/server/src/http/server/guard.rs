//! Read-only safety posture for one session: auto-review, external hooks and
//! which terminal modes this host can offer.

use super::*;

impl Server {
    pub(super) fn handle_guard(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let state = self.fold_session(id).map_err(fold_failure)?;
        let workspace = self.session_workspace(id)?;
        let cap = self.shared.options.default_approve.trim();
        let recorded = state.approve.trim();
        let mode = if recorded.is_empty() { cap } else { recorded };
        let active = mode.eq_ignore_ascii_case("auto") && !cap.eq_ignore_ascii_case("never");
        let hooks = h_agent_runtime::wiring::external_hooks::report(PathBuf::from(&workspace));
        let payload = json!({
            "sessionId": id,
            "autoReview": {
                "active": active,
                "mode": mode,
                "processCap": cap,
                "sandbox": state.sandbox,
            },
            "externalHooks": hooks,
            "terminal": {
                "command": self.shared.options.new_terminal.is_some(),
                "interactive": self.shared.options.new_pty.is_some(),
            },
        });
        Ok(Response::json(200, &payload))
    }
}
