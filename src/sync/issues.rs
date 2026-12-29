use super::{
    HashSet, Pass, PassError, SyncCoordinator, is_fatal, reserve_reached, still_current, storage,
};

impl SyncCoordinator {
    #[allow(clippy::too_many_lines)]
    pub(super) async fn sync_issues(
        &self,
        pass: &mut Pass,
        viewer: &str,
        discovery_complete: bool,
    ) -> Result<(), PassError> {
        pass.issues_complete = false;
        let inner = &self.inner;
        let mut complete = discovery_complete;
        let repos = self.included_repos().await?;
        if pass.mode == "selected" {
            let unavailable: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM selected_repositories chosen
                 LEFT JOIN repo_scopes s ON chosen.account_id = s.account_id AND chosen.repo_id = s.repo_id
                 LEFT JOIN repositories r ON chosen.account_id = r.account_id AND chosen.repo_id = r.id
                 WHERE chosen.account_id = ?1 AND (coalesce(s.included, 0) = 0
                    OR r.id IS NULL OR r.missing_discovery_count > 0))",
            )
            .bind(&inner.account_id)
            .fetch_one(&inner.pool)
            .await?;
            if repos.is_empty() || unavailable {
                complete = false;
                pass.report.add(
                    "Repository issues",
                    None,
                    None,
                    None,
                    "One or more selected repositories are unavailable.",
                );
            }
        }
        let allowed: HashSet<String> = repos.iter().map(|(id, _, _, _)| id.clone()).collect();
        let before: HashSet<String> =
            storage::scoped_issue_ids(&inner.pool, &inner.account_id, !pass.include_history)
                .await?
                .into_iter()
                .collect();
        let mut seen = HashSet::new();
        if pass.mode == "automatic" {
            self.ensure_current(pass).await?;
            if reserve_reached(pass) {
                return Ok(());
            }
            match inner
                .github
                .scan_issues(&pass.token, viewer, None, pass.include_history)
                .await
            {
                Ok(result) => {
                    self.persist_budget(pass, &result.rate_budget).await?;
                    self.ensure_current(pass).await?;
                    complete &= result.report.is_empty();
                    pass.report.extend(result.report);
                    seen.extend(result.items.iter().map(|item| item.issue.id.clone()));
                    still_current(
                        storage::save_issues_guarded(
                            &inner.pool,
                            &inner.account_id,
                            pass.generation,
                            &result.items,
                            &[],
                        )
                        .await?,
                    )?;
                }
                Err(error) if is_fatal(&error) => return Err(error.into()),
                Err(error) => {
                    complete = false;
                    pass.report
                        .add("My Issues", None, None, None, error.coverage_reason());
                }
            }
        }
        for (id, owner, name, _) in &repos {
            self.ensure_current(pass).await?;
            if reserve_reached(pass) {
                return Ok(());
            }
            match inner
                .github
                .scan_issues(
                    &pass.token,
                    viewer,
                    Some((id, owner, name)),
                    pass.include_history,
                )
                .await
            {
                Ok(result) => {
                    self.persist_budget(pass, &result.rate_budget).await?;
                    self.ensure_current(pass).await?;
                    complete &= result.report.is_empty();
                    pass.report.extend(result.report);
                    seen.extend(result.items.iter().map(|item| item.issue.id.clone()));
                    still_current(
                        storage::save_issues_guarded(
                            &inner.pool,
                            &inner.account_id,
                            pass.generation,
                            &result.items,
                            &[],
                        )
                        .await?,
                    )?;
                }
                Err(error) if is_fatal(&error) => return Err(error.into()),
                Err(error) => {
                    complete = false;
                    pass.report.add(
                        "Repository issues",
                        Some(&format!("{owner}/{name}")),
                        None,
                        None,
                        error.coverage_reason(),
                    );
                }
            }
        }
        let unseen: Vec<String> = before.difference(&seen).cloned().collect();
        for batch in unseen.chunks(crate::github::NODE_CHUNK) {
            self.ensure_current(pass).await?;
            if reserve_reached(pass) {
                return Ok(());
            }
            match inner
                .github
                .reconcile_issues(&pass.token, viewer, batch)
                .await
            {
                Ok(mut result) => {
                    self.persist_budget(pass, &result.rate_budget).await?;
                    self.ensure_current(pass).await?;
                    complete &= result.report.is_empty();
                    pass.report.extend(result.report);
                    result.items.retain(|item| {
                        if allowed.contains(&item.repo.id)
                            || (pass.mode == "automatic" && item.issue.authored)
                        {
                            true
                        } else {
                            result.hidden.push(item.issue.id.clone());
                            false
                        }
                    });
                    if result
                        .items
                        .iter()
                        .any(|item| pass.include_history || item.issue.is_open())
                    {
                        complete = false;
                        pass.report.add(
                            "Issue reconciliation",
                            None,
                            None,
                            None,
                            "An accessible issue was missing from the queue scan.",
                        );
                    }
                    still_current(
                        storage::reconcile_issues_guarded(
                            &inner.pool,
                            &inner.account_id,
                            pass.generation,
                            &result.items,
                            &result.removed,
                            &result.hidden,
                        )
                        .await?,
                    )?;
                }
                Err(error) if is_fatal(&error) => return Err(error.into()),
                Err(error) => {
                    complete = false;
                    pass.report.add(
                        "Issue reconciliation",
                        None,
                        None,
                        None,
                        error.coverage_reason(),
                    );
                }
            }
        }
        pass.issues_complete = complete;
        pass.complete &= complete;
        still_current(
            storage::set_issues_complete(&inner.pool, &inner.account_id, pass.generation, complete)
                .await?,
        )?;
        Ok(())
    }
}
