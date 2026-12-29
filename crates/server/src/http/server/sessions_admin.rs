//! Admin, capability, team, attachment and session-read routes split from sessions.rs (D-01).

use super::*;

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CiRerunBody {
    #[serde(default)]
    repo: String,
    #[serde(default)]
    run_id: u64,
    #[serde(default)]
    failed_only: bool,
    #[serde(default)]
    confirm: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CiReviewBody {
    #[serde(default)]
    repo: String,
    #[serde(default)]
    pr: u64,
    #[serde(default)]
    event: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    confirm: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CiCommentBody {
    #[serde(default)]
    repo: String,
    #[serde(default)]
    pr: u64,
    #[serde(default)]
    body: String,
    #[serde(default)]
    confirm: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CiMergeBody {
    #[serde(default)]
    repo: String,
    #[serde(default)]
    pr: u64,
    #[serde(default)]
    method: String,
    #[serde(default)]
    confirm: bool,
}

fn validated_team_dispatch(
    body: &crate::control_route::TeamDispatchRequest,
) -> std::result::Result<(String, Option<usize>), ApiFailure> {
    let team = body.team.trim();
    if !plain_name(team) {
        return Err(ApiFailure::new(
            422,
            code::UNPROCESSABLE,
            "a team slug is one path segment of lowercase letters, digits and hyphens",
        ));
    }
    if body.max_parallel == Some(0) {
        return Err(ApiFailure::new(
            422,
            code::UNPROCESSABLE,
            "maxParallel must be at least 1",
        ));
    }
    Ok((team.to_string(), body.max_parallel))
}

impl Server {
    pub(in crate::server) fn handle_usage(&self, id: &str) -> ApiResult<Response> {
        match crate::usage_route::summarize(&self.shared.options.data_dir, id) {
            Ok(usage) => Ok(Response::json(200, &usage)),
            Err(crate::usage_route::SummaryError::NotFound) => {
                Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"))
            }
            Err(crate::usage_route::SummaryError::Unreadable(error)) => Err(ApiFailure::new(
                500,
                code::LOG_READ_FAILED,
                format!("the session log could not be read: {}", error.message()),
            )),
        }
    }

    /// `GET /api/usage`: cross-session token overview over the newest session
    /// logs. A missing sessions directory is an empty overview, not an error;
    /// a directory that exists but cannot be listed is `500 log_read_failed`.
    pub(in crate::server) fn handle_usage_overview(
        &self,
        request: &Request,
    ) -> ApiResult<Response> {
        if request.method != "GET" {
            return Err(method_not_allowed("GET"));
        }
        let limit = parse_positive(
            request.query("limit"),
            crate::usage_route::DEFAULT_LIMIT,
            crate::usage_route::MAX_LIMIT,
            "limit must be a positive integer",
        )?;
        crate::usage_route::overview(&self.shared.options.data_dir, limit)
            .map(|report| Response::json(200, &report))
            .map_err(|error| {
                ApiFailure::new(
                    500,
                    code::LOG_READ_FAILED,
                    format!(
                        "the session directory could not be read: {}",
                        error.message()
                    ),
                )
            })
    }

    pub(in crate::server) fn handle_pr_publish(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) || !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let body: crate::control_route::PrPublishRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    "a publish needs a repo and a base branch; token may come from the request or the system credential",
                )
            })?;
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot publish a pull request",
            )
        })?;
        admin
            .publish_pr(id, &body)
            .map(|reply| Response::json(202, &reply))
            .map_err(control_failure)
    }

    /// `GET /api/sessions/{id}/ci`: read PR review state, check-runs and
    /// workflow runs with the saved GitHub credential. `repo`, `ref` and `pr`
    /// default to the recorded PR report when omitted.
    pub(in crate::server) fn handle_ci_status(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        if !valid_session_id(id) || !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let report = crate::delivery_route::read(&self.shared.options.data_dir, id)
            .ok()
            .and_then(|report| report.pull_request);
        let report_text = |pointer: &str| -> String {
            report
                .as_ref()
                .and_then(|value| value.pointer(pointer))
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string()
        };
        let mut repo = request.query("repo").unwrap_or("").trim().to_string();
        if repo.is_empty() {
            repo = report_text("/git/repo");
            if repo.is_empty() {
                repo = report_text("/publish/repo");
            }
        }
        if repo.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "repo is required (owner/name)",
            ));
        }
        let pr = match request
            .query("pr")
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(raw) => match raw.parse::<u64>() {
                Ok(number) if number > 0 => Some(number),
                _ => {
                    return Err(ApiFailure::new(
                        422,
                        code::UNPROCESSABLE,
                        "pr must be a positive integer",
                    ))
                }
            },
            None => report
                .as_ref()
                .and_then(|value| value.pointer("/publish/pullRequest/number"))
                .and_then(|value| value.as_u64())
                .filter(|number| *number > 0),
        };
        let mut reference = request.query("ref").unwrap_or("").trim().to_string();
        if reference.is_empty() {
            reference = report_text("/publish/branch");
        }
        if reference.is_empty() && pr.is_some() {
            reference = report_text("/git/branch");
        }
        if reference.is_empty() && pr.is_none() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "ref (branch, tag or SHA) or pr is required",
            ));
        }
        let admin = self.control_admin("read CI status")?;
        admin
            .ci_status(&crate::control_route::CiStatusRequest {
                repo,
                reference,
                pr,
            })
            .map(|reply| Response::json(200, &reply))
            .map_err(control_failure)
    }

    /// `POST /api/sessions/{id}/ci/rerun`: rerun one workflow run after the
    /// caller explicitly confirms. The confirmation is part of the wire shape
    /// so a stray request without it is refused before GitHub is contacted.
    pub(in crate::server) fn handle_ci_rerun(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) || !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let body: CiRerunBody = self.parse_json(request)?.ok_or_else(|| {
            ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a rerun needs repo, runId and confirm=true",
            )
        })?;
        if !body.confirm {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "rerunning a workflow requires explicit confirmation",
            ));
        }
        let repo = body.repo.trim().to_string();
        if repo.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "repo is required (owner/name)",
            ));
        }
        if body.run_id == 0 {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "runId must be a positive workflow run id",
            ));
        }
        let admin = self.control_admin("rerun CI")?;
        admin
            .ci_rerun(&crate::control_route::CiRerunRequest {
                repo,
                run_id: body.run_id,
                failed_only: body.failed_only,
            })
            .map(|reply| Response::json(202, &reply))
            .map_err(control_failure)
    }

    /// `POST /api/sessions/{id}/ci/review`: submit one pull-request review
    /// after the caller explicitly confirms.
    pub(in crate::server) fn handle_ci_review(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) || !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let body: CiReviewBody = self.parse_json(request)?.ok_or_else(|| {
            ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a review needs repo, pr, event and confirm=true",
            )
        })?;
        if !body.confirm {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "submitting a review requires explicit confirmation",
            ));
        }
        let repo = body.repo.trim().to_string();
        if repo.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "repo is required (owner/name)",
            ));
        }
        if body.pr == 0 {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "pr must be a positive pull request number",
            ));
        }
        if body.event.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "event must be approve, request-changes or comment",
            ));
        }
        let admin = self.control_admin("submit a pull-request review")?;
        admin
            .ci_review(&crate::control_route::CiReviewRequest {
                repo,
                pr: body.pr,
                event: body.event,
                body: body.body,
            })
            .map(|reply| Response::json(200, &reply))
            .map_err(control_failure)
    }

    /// `POST /api/sessions/{id}/ci/comment`: post one pull-request comment
    /// after the caller explicitly confirms.
    pub(in crate::server) fn handle_ci_comment(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) || !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let body: CiCommentBody = self.parse_json(request)?.ok_or_else(|| {
            ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a comment needs repo, pr, body and confirm=true",
            )
        })?;
        if !body.confirm {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "posting a comment requires explicit confirmation",
            ));
        }
        let repo = body.repo.trim().to_string();
        if repo.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "repo is required (owner/name)",
            ));
        }
        if body.pr == 0 {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "pr must be a positive pull request number",
            ));
        }
        if body.body.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "body is required",
            ));
        }
        let admin = self.control_admin("post a pull-request comment")?;
        admin
            .ci_comment(&crate::control_route::CiCommentRequest {
                repo,
                pr: body.pr,
                body: body.body,
            })
            .map(|reply| Response::json(200, &reply))
            .map_err(control_failure)
    }

    /// `POST /api/sessions/{id}/ci/merge`: merge one pull request after the
    /// caller explicitly confirms.
    pub(in crate::server) fn handle_ci_merge(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) || !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let body: CiMergeBody = self.parse_json(request)?.ok_or_else(|| {
            ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a merge needs repo, pr and confirm=true",
            )
        })?;
        if !body.confirm {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "merging a pull request requires explicit confirmation",
            ));
        }
        let repo = body.repo.trim().to_string();
        if repo.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "repo is required (owner/name)",
            ));
        }
        if body.pr == 0 {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "pr must be a positive pull request number",
            ));
        }
        let admin = self.control_admin("merge a pull request")?;
        admin
            .ci_merge(&crate::control_route::CiMergeRequest {
                repo,
                pr: body.pr,
                method: body.method,
            })
            .map(|reply| Response::json(200, &reply))
            .map_err(control_failure)
    }

    pub(in crate::server) fn handle_delivery(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        if !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let report =
            crate::delivery_route::read(&self.shared.options.data_dir, id).map_err(|error| {
                ApiFailure::new(
                    500,
                    code::LOG_READ_FAILED,
                    format!("the delivery report could not be read: {}", error.0),
                )
            })?;
        Ok(Response::json(200, &report))
    }

    /// Every board under `<dataDir>/teams/`. A data dir without that directory
    /// answers `{"boards":[]}` and is left without one: creating it here would
    /// make a read look like a run.
    pub(in crate::server) fn team_boards(&self) -> ApiResult<teams::Boards> {
        teams::list(&self.shared.options.data_dir)
            .map_err(|error| ApiFailure::new(500, code::LOG_READ_FAILED, error.0))
    }

    pub(in crate::server) fn capability_admin(
        &self,
    ) -> std::result::Result<&std::sync::Arc<dyn crate::control_route::Admin>, ApiFailure> {
        self.control_admin("read or change installed capabilities")
    }

    pub(in crate::server) fn control_admin(
        &self,
        action: &str,
    ) -> std::result::Result<&std::sync::Arc<dyn crate::control_route::Admin>, ApiFailure> {
        self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                format!("this server has no CLI, so it cannot {action}"),
            )
        })
    }

    /// `GET /api/github/credential`: whether a token exists, never the token.
    pub(in crate::server) fn handle_github_credential(&self) -> ApiResult<Response> {
        let admin = self.control_admin("read the GitHub credential")?;
        let status = admin.github_credential().map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    /// `POST /api/github/credential`: save one token in the system store.
    pub(in crate::server) fn handle_github_credential_save(
        &self,
        request: &Request,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::GithubCredentialRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.token.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a credential needs a token",
            ));
        }
        let admin = self.control_admin("save the GitHub credential")?;
        let status = admin
            .set_github_credential(&body.token)
            .map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    /// `DELETE /api/github/credential`: remove the one saved token.
    pub(in crate::server) fn handle_github_credential_remove(
        &self,
        request: &Request,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.control_admin("remove the GitHub credential")?;
        let status = admin.remove_github_credential().map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    pub(in crate::server) fn handle_skills(&self) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let report = admin.skills().map_err(control_failure)?;
        Ok(Response::json(200, &report))
    }

    pub(in crate::server) fn handle_skill_detail(&self, name: &str) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let detail = admin.skill_detail(name).map_err(control_failure)?;
        Ok(Response::json(200, &detail))
    }

    pub(in crate::server) fn handle_skill_roots(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillRootsUpdateRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        let admin = self.capability_admin()?;
        let report = admin.set_skill_roots(&body).map_err(control_failure)?;
        Ok(Response::json(200, &report))
    }

    pub(in crate::server) fn toggle_capability(
        &self,
        request: &Request,
        name: &str,
        enabled: bool,
        apply: impl FnOnce(
            &dyn crate::control_route::Admin,
            &str,
            bool,
        ) -> std::result::Result<
            crate::control_route::MutationReply,
            crate::control_route::Problem,
        >,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = apply(admin.as_ref(), name, enabled).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_skill_toggle(
        &self,
        request: &Request,
        name: &str,
        enabled: bool,
    ) -> ApiResult<Response> {
        self.toggle_capability(request, name, enabled, |admin, name, enabled| {
            admin.set_skill_enabled(name, enabled)
        })
    }

    pub(in crate::server) fn handle_skill_update(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillUpdateRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.description.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a skill needs a non-empty description",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.update_skill(name, &body).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_skill_install(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillInstallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    "an install needs a source directory",
                )
            })?;
        if body.from.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "an install needs a source directory",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.install_skill(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    pub(in crate::server) fn handle_skill_create(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillCreateRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.name.trim().is_empty() || body.description.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a skill needs a name and a description",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.create_skill(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    pub(in crate::server) fn handle_skill_delete(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.delete_skill(name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_skill_open(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillOpenRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        let target = if body.target.trim().is_empty() {
            "file"
        } else {
            body.target.trim()
        };
        if target != "file" && target != "folder" {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a skill target is file or folder",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.open_skill(name, target).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_mcp(&self) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let report = admin.mcp().map_err(control_failure)?;
        Ok(Response::json(200, &report))
    }

    pub(in crate::server) fn handle_mcp_log(&self, request: &Request) -> ApiResult<Response> {
        let limit = request
            .query("limit")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(50)
            .min(h_agent_config::MCP_CONNECTION_LOG_LIMIT);
        let admin = self.capability_admin()?;
        let entries = admin.mcp_log(limit).map_err(control_failure)?;
        Ok(Response::json(
            200,
            &crate::control_route::McpLogReport { entries },
        ))
    }

    pub(in crate::server) fn handle_mcp_toggle(
        &self,
        request: &Request,
        name: &str,
        enabled: bool,
    ) -> ApiResult<Response> {
        self.toggle_capability(request, name, enabled, |admin, name, enabled| {
            admin.set_mcp_enabled(name, enabled)
        })
    }

    pub(in crate::server) fn handle_plugin_toggle(
        &self,
        request: &Request,
        name: &str,
        enabled: bool,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: Option<crate::control_route::PluginTrustRequest> = self.parse_json(request)?;
        let trust_native_ui = body.is_some_and(|value| value.trust_native_ui);
        let admin = self.capability_admin()?;
        let reply = admin
            .set_plugin_enabled(name, enabled, trust_native_ui)
            .map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_plugin_remove(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.remove_plugin(name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_plugin_update(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: Option<crate::control_route::PluginTrustRequest> = self.parse_json(request)?;
        let trust_native_ui = body.is_some_and(|value| value.trust_native_ui);
        let admin = self.capability_admin()?;
        let reply = admin
            .update_plugin(name, trust_native_ui)
            .map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_mcp_update(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let mut body: crate::control_route::McpUpdateRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        body.name = name.to_string();
        if body.command.is_empty() && body.url.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a server needs a command or a url",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.update_mcp(&body).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_mcp_install(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::McpInstallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.name.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "an MCP server needs a name",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.install_mcp(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    pub(in crate::server) fn handle_mcp_remove(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.remove_mcp(name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_mcp_probe(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.probe_mcp(name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_mcp_oauth_status(&self, name: &str) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let status = admin.mcp_oauth_status(name).map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    pub(in crate::server) fn handle_mcp_oauth_login(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.start_mcp_oauth(name).map_err(control_failure)?;
        Ok(Response::json(202, &reply))
    }

    pub(in crate::server) fn handle_mcp_oauth_logout(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let status = admin.logout_mcp_oauth(name).map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    pub(in crate::server) fn handle_market(&self) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let report = admin.market().map_err(control_failure)?;
        Ok(Response::json(200, &report))
    }

    pub(in crate::server) fn handle_market_search(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::MarketSearchRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.index.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a search needs an index URL",
            ));
        }
        if body.query.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a search needs a word to look for",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.market_search(&body).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_market_install(
        &self,
        request: &Request,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::MarketInstallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.index.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "an install needs an index URL",
            ));
        }
        if body.name.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "an install needs a bundle name",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.market_install(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    pub(in crate::server) fn handle_market_remove(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::MarketInstallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.name.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a remove needs a bundle name",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.market_remove(&body.name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    /// `POST /api/market/rollback`: put back the newest kept snapshot, or the one
    /// named by `snapshotId`. The CLI verifies both the current install and the
    /// snapshot before moving either, so a refusal there leaves both untouched.
    pub(in crate::server) fn handle_market_rollback(
        &self,
        request: &Request,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::MarketRollbackRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.name.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a rollback needs a bundle name",
            ));
        }
        let snapshot = body.snapshot_id.trim();
        let snapshot_id = (!snapshot.is_empty()).then_some(snapshot);
        let admin = self.capability_admin()?;
        let reply = admin
            .market_rollback(&body.name, snapshot_id)
            .map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    /// `GET /api/teams/roster`: the CLI-owned roster, used to populate the
    /// dispatch form. The route is read-only, but a server without a CLI still
    /// answers 501 rather than exposing an empty roster that would look like
    /// "no teams are installed".
    pub(in crate::server) fn handle_team_roster(&self) -> ApiResult<Response> {
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot read the roster",
            )
        })?;
        let roster = admin.team_roster().map_err(control_failure)?;
        Ok(Response::json(200, &roster))
    }

    /// `GET /api/teams/{board}/log`: the background process log written by
    /// `Control::dispatch_team`. It is a bounded read; a missing log is 404,
    /// and a line-truncated answer says so instead of pretending it is whole.
    pub(in crate::server) fn handle_team_log(&self, board: &str) -> ApiResult<Response> {
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        let path = self
            .shared
            .options
            .data_dir
            .join("reports")
            .join("teams")
            .join(format!("{board}.log"));
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ApiFailure::new(404, code::NOT_FOUND, "no such log"))
            }
            Err(error) => {
                return Err(ApiFailure::new(
                    500,
                    code::LOG_READ_FAILED,
                    format!("the team log could not be read: {error}"),
                ))
            }
        };
        const LIMIT: usize = 1 << 20;
        let truncated = bytes.len() > LIMIT;
        let slice = if truncated {
            &bytes[..LIMIT]
        } else {
            &bytes[..]
        };
        let log = String::from_utf8_lossy(slice).into_owned();
        Ok(Response::json(
            200,
            &crate::control_route::TeamLog {
                board: board.to_string(),
                log,
                truncated,
            },
        ))
    }

    /// `POST /api/teams`: start one roster team on a fresh board. The CLI owns
    /// the roster and the workers; this route only validates the name shape and
    /// hands the request over. A server without a CLI answers 501.
    pub(in crate::server) fn handle_team_dispatch(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::TeamDispatchRequest = self
            .parse_json(request)?
            .ok_or_else(|| ApiFailure::new(422, code::UNPROCESSABLE, "a dispatch needs a team"))?;
        let (team, max_parallel) = validated_team_dispatch(&body)?;
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot dispatch a team",
            )
        })?;
        let reply = admin
            .dispatch_team(&crate::control_route::TeamDispatchRequest { team, max_parallel })
            .map_err(control_failure)?;
        Ok(Response::json(202, &reply))
    }

    /// `POST /api/teams/{board}/retry`: run the same team into an existing
    /// board. Completed tasks are skipped by the CLI; the pending/failed rows
    /// are claimed again. This never edits a terminal task back to `pending`
    /// from the browser — the board's own transitions remain the only writer.
    pub(in crate::server) fn handle_team_retry(
        &self,
        request: &Request,
        board: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        let body: crate::control_route::TeamDispatchRequest = self
            .parse_json(request)?
            .ok_or_else(|| ApiFailure::new(422, code::UNPROCESSABLE, "a retry needs a team"))?;
        let (team, max_parallel) = validated_team_dispatch(&body)?;
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot retry a team",
            )
        })?;
        let reply = admin
            .retry_team(
                board,
                &crate::control_route::TeamDispatchRequest { team, max_parallel },
            )
            .map_err(control_failure)?;
        Ok(Response::json(202, &reply))
    }

    /// `POST /api/teams/{board}/stop`: stop a run this process started. A board
    /// that already finished, or one started by another process, is a conflict:
    /// guessing a pid from a directory name is how a stale board kills a
    /// stranger.
    pub(in crate::server) fn handle_team_stop(
        &self,
        request: &Request,
        board: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot stop a team",
            )
        })?;
        let reply = admin.stop_team(board).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    /// `POST /api/teams/{board}/tasks`: enqueue one task on an existing board.
    /// The CLI validates the dependency edge before writing; the browser only
    /// renders the row the board now carries.
    pub(in crate::server) fn handle_team_enqueue(
        &self,
        request: &Request,
        board: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        let body: crate::control_route::TeamEnqueueRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "an enqueue needs a subject")
            })?;
        if body.subject.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a task needs a subject",
            ));
        }
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot enqueue a task",
            )
        })?;
        let reply = admin
            .enqueue_team_task(board, &body)
            .map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    /// `POST /api/teams/{board}/tasks/{id}/retry`: retry one failed task. A
    /// task that is not `failed` is a typed conflict; an exhausted budget is
    /// refused later by the claim gate, not here.
    pub(in crate::server) fn handle_team_task_retry(
        &self,
        request: &Request,
        board: &str,
        task_id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        if !plain_name(task_id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such task"));
        }
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot retry a task",
            )
        })?;
        let reply = admin
            .retry_team_task(board, task_id)
            .map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    /// `POST /api/teams/{board}/tasks/{id}/reopen`: put an `in_progress` task
    /// back to pending and clear its owner for an old board whose worker died.
    /// Tasks in any other state are a typed conflict.
    pub(in crate::server) fn handle_team_task_reopen(
        &self,
        request: &Request,
        board: &str,
        task_id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        if !plain_name(task_id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such task"));
        }
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot reopen a task",
            )
        })?;
        let reply = admin
            .reopen_team_task(board, task_id)
            .map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(in crate::server) fn handle_team_board(&self, name: &str) -> ApiResult<Response> {
        // The name is a single path segment or it is nothing. `teams::one`
        // refuses `..`, `.` and every separator before it builds a path, the
        // same order `Blobs::get` checks an attachment id in.
        let board = teams::one(&self.shared.options.data_dir, name)
            .map_err(|error| ApiFailure::new(500, code::LOG_READ_FAILED, error.0))?;
        match board {
            Some(board) => Ok(Response::json(200, &board)),
            // One answer for "unknown" and "not a plain name": the difference
            // would describe the layout of somebody else's disk.
            None => Err(ApiFailure::new(404, code::NOT_FOUND, "no such team board")),
        }
    }

    pub(in crate::server) fn handle_attachment(&self, id: &str, name: &str) -> ApiResult<Response> {
        let path = self.session_path(id);
        if !path.is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        // The name must appear in *this* session's log. Serving any blob that
        // exists would make every session's URL a key to every other session's
        // files, which is not a property anyone asked for. The log is folded
        // one record at a time; the whole file is never held as a string.
        let mut media_type = None;
        let mut found = false;
        visit_values(&path, |value| {
            if found {
                return Ok(());
            }
            let Some(refs) = value
                .get("payload")
                .and_then(|payload| payload.get("attachments"))
                .and_then(Value::as_array)
            else {
                return Ok(());
            };
            for reference in refs {
                if reference.get("id").and_then(Value::as_str) == Some(name) {
                    found = true;
                    media_type = reference
                        .get("mediaType")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    break;
                }
            }
            Ok(())
        })
        .map_err(|_| {
            ApiFailure::new(
                500,
                code::LOG_READ_FAILED,
                "the session log could not be read",
            )
        })?;
        if !found {
            // One answer for "not in this session" and "never existed": the
            // difference describes somebody else's data.
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such attachment"));
        }
        let blobs = Blobs::new(self.blob_dir());
        let bytes = blobs
            .get(name)
            .map_err(|_| ApiFailure::new(404, code::NOT_FOUND, "no such attachment"))?;
        let response = Response::new(200, bytes)
            .header(
                "Content-Type",
                media_type
                    .unwrap_or_else(|| "application/octet-stream".to_string())
                    .as_str(),
            )
            // These bytes were uploaded by the operator's own client; running
            // them as a document in the origin that holds the token would be a
            // hole.
            .header("X-Content-Type-Options", "nosniff")
            .header("Content-Disposition", "attachment")
            .header("Cache-Control", "private, max-age=31536000, immutable");
        Ok(response)
    }

    pub(in crate::server) fn handle_list(&self, request: &Request) -> ApiResult<Response> {
        let limit = parse_positive(
            request.query("limit"),
            50,
            200,
            "limit must be a positive integer",
        )?;
        let status_filter = request.query("status").unwrap_or("").trim();
        if !status_filter.is_empty()
            && !matches!(
                status_filter,
                status::IDLE
                    | status::RUNNING
                    | status::AWAITING_APPROVAL
                    | status::ENDED
                    | status::ABORTED
            )
        {
            return Err(ApiFailure::bad("unknown status filter")
                .with_details(json!({ "status": status_filter })));
        }
        let cursor = match request.query("cursor") {
            Some(raw) if !raw.is_empty() => {
                Some(decode_cursor(raw).ok_or_else(|| ApiFailure::bad("invalid cursor"))?)
            }
            _ => None,
        };

        let mut states = self.list_session_summaries().map_err(fold_failure)?;
        states.retain(|state| {
            if !status_filter.is_empty() && state.status != status_filter {
                return false;
            }
            match &cursor {
                None => true,
                Some((updated, id)) => {
                    state.updated_at < *updated
                        || (state.updated_at == *updated && state.id.as_str() > id.as_str())
                }
            }
        });
        let has_more = states.len() > limit;
        states.truncate(limit);
        let next_cursor = if has_more {
            states
                .last()
                .map(|state| encode_cursor(state.updated_at, &state.id))
        } else {
            None
        };
        Ok(Response::json(
            200,
            &SessionList {
                sessions: states,
                next_cursor,
            },
        ))
    }

    pub(in crate::server) fn handle_detail(&self, id: &str) -> ApiResult<Response> {
        let state = self.fold_session(id).map_err(fold_failure)?;
        Ok(Response::json(200, &state.detail()))
    }

    /// Fold older history into one summary record on demand.
    ///
    /// This is the `/compact` command's server half. It refuses while a turn is
    /// open (the planner would cut into the prompt the user is waiting on) and
    /// in a read-only session (a summary is a write). `compacted:false` is a
    /// real answer: the log was shorter than the compaction floor.
    pub(in crate::server) fn handle_compact(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        if !self.session_writes(id)? {
            return Err(ApiFailure::new(
                403,
                code::FORBIDDEN,
                "this session is read-only; compaction writes a summary",
            ));
        }
        let state = self.fold_session(id).map_err(fold_failure)?;
        if state.turns.turn_open || !state.approvals.pending.is_empty() {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "a turn is running; wait for it to finish before compacting",
            ));
        }
        let Some(factory) = self.shared.options.new_runner.as_ref() else {
            return Err(ApiFailure::new(
                503,
                "unavailable",
                "turn execution is not configured in this process",
            ));
        };
        let runner = factory(id);
        let compacted = runner.compact(id).map_err(|failure| {
            let message = failure.message();
            let status = if message.contains("not supported") {
                501
            } else {
                500
            };
            ApiFailure::new(status, code::INTERNAL, message)
        })?;
        Ok(Response::json(
            200,
            &json!({ "sessionId": id, "compacted": compacted }),
        ))
    }

    /// The session's own JSONL log, exactly as it sits on disk.
    ///
    /// This is the record the agent wrote, not a projection: the download is
    /// meant to be attached to a bug report or replayed elsewhere. It is served
    /// as an attachment so a browser saves it instead of rendering it.
    pub(in crate::server) fn handle_session_log(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let path = self.session_path(id);
        let bytes = std::fs::read(&path).map_err(|_| {
            ApiFailure::new(404, code::NOT_FOUND, "this session has no readable log")
        })?;
        let filename = format!("{id}.jsonl");
        Ok(Response::new(200, bytes)
            .header("Content-Type", "application/x-ndjson; charset=utf-8")
            .header(
                "Content-Disposition",
                format!("attachment; filename=\"{filename}\""),
            ))
    }

    pub(in crate::server) fn handle_events(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        let state = self.fold_session(id).map_err(fold_failure)?;
        let after = match request.query("after") {
            None => 0,
            Some(value) => value
                .parse::<u64>()
                .map_err(|_| ApiFailure::bad("after must be a non-negative integer"))?,
        };
        let before = match request.query("before") {
            None => None,
            Some(value) => Some(
                value
                    .parse::<u64>()
                    .map_err(|_| ApiFailure::bad("before must be a non-negative integer"))?,
            ),
        };
        if before.is_some() && after > 0 {
            return Err(ApiFailure::bad("after and before cannot be combined"));
        }
        let limit = parse_positive(
            request.query("limit"),
            100,
            1000,
            "limit must be a positive integer",
        )?;
        let q = match request.query("q") {
            None => None,
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else if trimmed.chars().count() > 256 {
                    return Err(ApiFailure::bad("q must be at most 256 characters"));
                } else {
                    Some(trimmed.to_string())
                }
            }
        };
        let kind = match request.query("type") {
            None => None,
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else if trimmed.chars().count() > 128 {
                    return Err(ApiFailure::bad("type must be at most 128 characters"));
                } else {
                    Some(trimmed.to_string())
                }
            }
        };
        let filter = EventFilter { kind, query: q };
        let index = self.event_index(id);
        let mut page = EventsPage {
            session_id: id.to_string(),
            from: 0,
            to: 0,
            last_seq: state.last_seq,
            events: Vec::new(),
            next_after: after,
            types: None,
        };
        if let Some(before) = before {
            // 向前读：取 before 之前最后 limit 条匹配事件，按 seq 升序，让客户端能
            // prepend 到已有事件前面。`from > 1` 就是可能还有更早一页的判据。
            let (records, types) =
                read_event_window(&index, &state.path, None, Some(before), limit, &filter)
                    .map_err(|_| fold_failure(FoldError::Read))?;
            page.types = Some(types);
            if records.is_empty() {
                page.next_after = state.last_seq;
                return Ok(Response::json(200, &page));
            }
            page.from = records.first().map(|record| record.0).unwrap_or(0);
            page.to = records.last().map(|record| record.0).unwrap_or(0);
            page.next_after = page.to;
            page.events = records.into_iter().map(|(_, value)| value).collect();
            return Ok(Response::json(200, &page));
        }
        if after >= state.last_seq {
            let (_, types) = read_event_window(&index, &state.path, Some(after), None, 0, &filter)
                .map_err(|_| fold_failure(FoldError::Read))?;
            page.types = Some(types);
            return Ok(Response::json(200, &page));
        }
        let (records, types) =
            read_event_window(&index, &state.path, Some(after), None, limit, &filter)
                .map_err(|_| fold_failure(FoldError::Read))?;
        page.types = Some(types);
        if records.is_empty() {
            page.next_after = state.last_seq;
            return Ok(Response::json(200, &page));
        }
        page.from = records.first().map(|record| record.0).unwrap_or(0);
        page.to = records.last().map(|record| record.0).unwrap_or(0);
        // A short filtered page means the scan reached the log tail; advancing
        // the cursor to lastSeq lets a poller stop instead of re-asking forever.
        page.next_after = if records.len() < limit {
            state.last_seq
        } else {
            page.to
        };
        page.events = records.into_iter().map(|(_, value)| value).collect();
        Ok(Response::json(200, &page))
    }
}
