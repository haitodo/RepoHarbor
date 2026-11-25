use crate::models::GitHubRepo;
use serde::Deserialize;
use std::process::Command;

const REPOS: &str = "user/repos?per_page=100&affiliation=owner,collaborator,organization_member";

#[derive(Deserialize)]
struct Owner {
    login: String,
}

#[derive(Deserialize)]
struct ApiRepo {
    name: String,
    owner: Owner,
    clone_url: String,
    ssh_url: String,
    default_branch: String,
    private: bool,
    archived: bool,
    fork: bool,
    updated_at: String,
    pushed_at: Option<String>,
    visibility: Option<String>,
}

fn append_page(
    repos: &mut Vec<GitHubRepo>,
    page: Vec<ApiRepo>,
    exclude_forks: bool,
    exclude_archived: bool,
) {
    repos.extend(
        page.into_iter()
            .filter(|r| !(exclude_forks && r.fork || exclude_archived && r.archived))
            .map(|r| GitHubRepo {
                name: r.name,
                owner: r.owner.login,
                clone_url: r.clone_url,
                ssh_url: r.ssh_url,
                default_branch: r.default_branch,
                is_private: r.private,
                is_archived: r.archived,
                is_fork: r.fork,
                updated_at: r.updated_at.max(r.pushed_at.unwrap_or_default()),
                visibility: r
                    .visibility
                    .unwrap_or_else(|| if r.private { "private" } else { "public" }.into()),
            }),
    );
}

pub async fn fetch_github_repositories(
    token: Option<&str>,
    exclude_forks: bool,
    exclude_archived: bool,
) -> Result<Vec<GitHubRepo>, String> {
    let mut repos = Vec::new();
    if let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) {
        let client = reqwest::Client::builder()
            .user_agent("RepoHarbor")
            .build()
            .map_err(|e| e.to_string())?;
        for page in 1.. {
            let url = format!("https://api.github.com/{REPOS}&page={page}");
            let response = client
                .get(url)
                .bearer_auth(token)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| format!("GitHub API: {e}"))?;
            let items: Vec<ApiRepo> = response
                .json()
                .await
                .map_err(|e| format!("GitHub API: {e}"))?;
            let finished = items.len() < 100;
            append_page(&mut repos, items, exclude_forks, exclude_archived);
            if finished {
                break;
            }
        }
        return Ok(repos);
    }

    tauri::async_runtime::spawn_blocking(move || {
        let mut cmd = Command::new("gh");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let output = cmd
            .args(["api", "--hostname", "github.com", "--paginate", REPOS])
            .output()
            .map_err(|e| format!("gh CLI 実行不可: {e}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        // gh api writes one JSON array per page, including an empty array for an empty account.
        for page in serde_json::Deserializer::from_slice(&output.stdout).into_iter::<Vec<ApiRepo>>()
        {
            append_page(
                &mut repos,
                page.map_err(|e| format!("gh CLI: {e}"))?,
                exclude_forks,
                exclude_archived,
            );
        }
        Ok(repos)
    })
    .await
    .map_err(|e| e.to_string())?
}
