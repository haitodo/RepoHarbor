use crate::models::GitHubRepo;
use serde_json::Value;
use std::process::Command;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// GitHubリポジトリ取得クライアント
pub async fn fetch_github_repositories(
    token: Option<&str>,
    exclude_forks: bool,
    exclude_archived: bool,
) -> Result<Vec<GitHubRepo>, String> {
    // まず GitHub CLI (`gh`) が利用可能か試行
    if let Ok(gh_repos) = fetch_via_gh_cli(exclude_forks, exclude_archived) {
        if !gh_repos.is_empty() {
            return Ok(gh_repos);
        }
    }

    // `gh` CLI が無い場合は GitHub API を使用
    fetch_via_github_api(token, exclude_forks, exclude_archived).await
}

/// GitHub CLI (`gh repo list`) 経由で取得
fn fetch_via_gh_cli(
    exclude_forks: bool,
    exclude_archived: bool,
) -> Result<Vec<GitHubRepo>, String> {
    let mut cmd = Command::new("gh");
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    cmd.args(&[
        "repo",
        "list",
        "--limit",
        "1000",
        "--json",
        "name,owner,url,sshUrl,defaultBranchRef,isPrivate,isArchived,isFork,updatedAt,visibility",
    ]);

    let output = cmd
        .output()
        .map_err(|e| format!("gh CLI 実行不可: {}", e))?;

    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).to_string());
    }

    let json_val: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("gh CLI 出力パースエラー: {}", e))?;

    let mut repos = Vec::new();
    if let Some(arr) = json_val.as_array() {
        for item in arr {
            let is_fork = item["isFork"].as_bool().unwrap_or(false);
            let is_archived = item["isArchived"].as_bool().unwrap_or(false);

            if exclude_forks && is_fork {
                continue;
            }
            if exclude_archived && is_archived {
                continue;
            }

            let owner = item["owner"]["login"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let default_branch = item["defaultBranchRef"]["name"]
                .as_str()
                .unwrap_or("main")
                .to_string();

            repos.push(GitHubRepo {
                name: item["name"].as_str().unwrap_or_default().to_string(),
                owner,
                clone_url: item["url"].as_str().unwrap_or_default().to_string(),
                ssh_url: item["sshUrl"].as_str().unwrap_or_default().to_string(),
                default_branch,
                is_private: item["isPrivate"].as_bool().unwrap_or(false),
                is_archived,
                is_fork,
                updated_at: item["updatedAt"].as_str().unwrap_or_default().to_string(),
                visibility: item["visibility"].as_str().unwrap_or("PUBLIC").to_string(),
            });
        }
    }

    Ok(repos)
}

/// GitHub REST API (`GET /user/repos`) 経由で取得 (ページネーション対応)
async fn fetch_via_github_api(
    token: Option<&str>,
    exclude_forks: bool,
    exclude_archived: bool,
) -> Result<Vec<GitHubRepo>, String> {
    let token = match token {
        Some(t) if !t.trim().is_empty() => t.trim(),
        _ => {
            return Err(
                "GitHub Access Token が設定されていないため API 取得をスキップします。".to_string(),
            )
        }
    };

    let client = reqwest::Client::builder()
        .user_agent("GRBM-App/1.0")
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {}", e))?;

    let mut repos = Vec::new();
    let mut page = 1;
    let per_page = 100;

    loop {
        let url = format!(
            "https://api.github.com/user/repos?per_page={}&page={}&affiliation=owner,collaborator,organization_member",
            per_page, page
        );

        let res = client
            .get(&url)
            .header("Authorization", format!("token {}", token))
            .header("Accept", "application/vnd.github.v3+json")
            .send()
            .await
            .map_err(|e| format!("GitHub API リクエスト失敗: {}", e))?;

        if !res.status().is_success() {
            let status = res.status();
            let err_text = res.text().await.unwrap_or_default();
            return Err(format!("GitHub API エラー ({}) : {}", status, err_text));
        }

        let json_arr: Vec<Value> = res
            .json()
            .await
            .map_err(|e| format!("GitHub API レスポンスパース失敗: {}", e))?;

        if json_arr.is_empty() {
            break; // 全ページ取得完了
        }

        let count = json_arr.len();
        for item in json_arr {
            let is_fork = item["fork"].as_bool().unwrap_or(false);
            let is_archived = item["archived"].as_bool().unwrap_or(false);

            if exclude_forks && is_fork {
                continue;
            }
            if exclude_archived && is_archived {
                continue;
            }

            let name = item["name"].as_str().unwrap_or_default().to_string();
            let owner = item["owner"]["login"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let clone_url = item["clone_url"].as_str().unwrap_or_default().to_string();
            let ssh_url = item["ssh_url"].as_str().unwrap_or_default().to_string();
            let default_branch = item["default_branch"]
                .as_str()
                .unwrap_or("main")
                .to_string();
            let is_private = item["private"].as_bool().unwrap_or(false);
            let updated_at = item["updated_at"].as_str().unwrap_or_default().to_string();
            let visibility = item["visibility"].as_str().unwrap_or("public").to_string();

            repos.push(GitHubRepo {
                name,
                owner,
                clone_url,
                ssh_url,
                default_branch,
                is_private,
                is_archived,
                is_fork,
                updated_at,
                visibility,
            });
        }

        if count < per_page {
            break;
        }

        page += 1;
        if page > 10 {
            // 最大1000件安全上限
            break;
        }
    }

    Ok(repos)
}
