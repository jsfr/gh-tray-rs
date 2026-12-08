use crate::types::*;
use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Longest a `gh` call may run. A request that never returns would otherwise
/// block the polling thread, and the menu would stop updating with no warning.
const GH_TIMEOUT: Duration = Duration::from_secs(30);

/// Run `gh` CLI with given args and optional token.
pub fn run_gh(token: Option<&str>, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("gh");
    cmd.args(args);

    if let Some(t) = token {
        cmd.env("GH_TOKEN", t);
    }

    let output = output_with_timeout(cmd, GH_TIMEOUT)?;

    if output.status.success() {
        String::from_utf8(output.stdout)
            .map(|s| s.trim().to_string())
            .map_err(|e| format!("Invalid UTF-8 in gh output: {e}"))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(stderr.trim().to_string())
    }
}

/// Run `cmd` like `Command::output`, but kill it once it runs past `timeout`.
fn output_with_timeout(mut cmd: Command, timeout: Duration) -> Result<Output, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to start gh: {e}"))?;

    // Drain both pipes while waiting: a child that fills a pipe buffer never exits.
    let stdout = read_to_end_in_background(child.stdout.take());
    let stderr = read_to_end_in_background(child.stderr.take());

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("gh did not finish within {}s", timeout.as_secs()));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("Failed to wait for gh: {e}"));
            }
        }
    };

    Ok(Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn read_to_end_in_background(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    })
}

pub fn validate_auth(token: Option<&str>) -> Result<(), String> {
    run_gh(token, &["auth", "status"]).map(|_| ())
}

pub fn get_username(token: Option<&str>) -> Result<String, String> {
    run_gh(token, &["api", "user", "--jq", ".login"])
}

pub fn resolve_token(account: &str) -> Result<String, String> {
    run_gh(None, &["auth", "token", "--user", account])
}

const GRAPHQL_QUERY: &str = r#"
query($searchQuery: String!) {
  search(query: $searchQuery, type: ISSUE, first: 100) {
    nodes {
      ... on PullRequest {
        title
        url
        number
        isDraft
        reviewDecision
        repository { nameWithOwner }
        author { login }
        reviewRequests(first: 10) {
          nodes {
            requestedReviewer {
              ... on User { login }
            }
          }
        }
        assignees(first: 10) {
          nodes { login }
        }
        reviews(last: 20, states: [APPROVED, CHANGES_REQUESTED]) {
          nodes { state author { __typename } }
        }
        commentedReviews: reviews(last: 20, states: [COMMENTED]) {
          nodes { author { __typename login } }
        }
        latestOpinionatedReviews(first: 20) {
          nodes { state author { __typename login } }
        }
        viewerLatestReview { state }
        commits(last: 1) {
          nodes {
            commit {
              statusCheckRollup { state }
            }
          }
        }
        mergeable
        isInMergeQueue
        autoMergeRequest { enabledAt }
        stackEntry { position stack { size } }
        labels(first: 20) { nodes { name } }
      }
    }
  }
}
"#;

pub fn fetch_pull_requests(
    token: Option<&str>,
    username: &str,
) -> Result<PullRequestGroup, String> {
    let search_query = format!("sort:updated-desc type:pr state:open involves:{username}");
    let query_arg = format!("query={GRAPHQL_QUERY}");
    let search_arg = format!("searchQuery={search_query}");

    let json = run_gh(
        token,
        &["api", "graphql", "-f", &query_arg, "-f", &search_arg],
    )?;

    parse_response(&json, username)
}

fn parse_response(json: &str, username: &str) -> Result<PullRequestGroup, String> {
    let doc: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("Failed to parse JSON: {e}"))?;

    let nodes = &doc["data"]["search"]["nodes"];
    let nodes = nodes.as_array().ok_or("Expected nodes array in response")?;

    let mut mine = Vec::new();
    let mut assigned = Vec::new();
    let mut needs_review = Vec::new();

    for node in nodes {
        let Some(mut pr) = parse_pull_request(node) else {
            continue;
        };

        let author = node["author"]["login"].as_str().unwrap_or("");
        let reviewers = parse_reviewer_logins(node);
        let assignees = parse_assignee_logins(node);
        let is_requested = reviewers.iter().any(|r| r.eq_ignore_ascii_case(username));
        pr.viewer_review_requested = is_requested;
        pr.approved_by_other = parse_approved_by_other(node, username);

        if author.eq_ignore_ascii_case(username) {
            mine.push(pr);
        } else if assignees.iter().any(|a| a.eq_ignore_ascii_case(username)) {
            assigned.push(pr);
        } else if !pr.is_draft {
            let has_open_review = matches!(
                pr.viewer_review_state,
                Some(ViewerReviewState::Commented | ViewerReviewState::ChangesRequested)
            );
            if is_requested || has_open_review {
                needs_review.push(pr);
            }
        }
    }

    Ok(PullRequestGroup {
        mine,
        assigned,
        needs_review,
        hidden: Vec::new(),
    })
}

fn parse_pull_request(node: &serde_json::Value) -> Option<PullRequest> {
    let title = node["title"].as_str()?;

    Some(PullRequest {
        title: title.to_string(),
        url: node["url"].as_str().unwrap_or("").to_string(),
        number: node["number"].as_u64()? as u32,
        repository: node["repository"]["nameWithOwner"]
            .as_str()
            .unwrap_or("")
            .to_string(),
        is_draft: node["isDraft"].as_bool().unwrap_or(false),
        check_status: parse_check_status(node),
        review_status: parse_review_status(node),
        viewer_review_state: parse_viewer_review_state(node),
        viewer_review_requested: false,
        has_conflicts: node["mergeable"].as_str() == Some("CONFLICTING"),
        is_mergeable: node["mergeable"].as_str() == Some("MERGEABLE"),
        in_merge_queue: node["isInMergeQueue"].as_bool().unwrap_or(false),
        auto_merge_enabled: !node["autoMergeRequest"].is_null(),
        approved_by_other: false,
        stack: parse_stack(node),
        is_labelled_stale: node["labels"]["nodes"].as_array().is_some_and(|labels| {
            labels.iter().any(|label| {
                label["name"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case("stale"))
            })
        }),
    })
}

fn parse_stack(node: &serde_json::Value) -> Option<(u32, u32)> {
    let entry = &node["stackEntry"];
    let position = entry["position"].as_u64()?;
    let size = entry["stack"]["size"].as_u64()?;
    Some((position as u32, size as u32))
}

fn parse_viewer_review_state(node: &serde_json::Value) -> Option<ViewerReviewState> {
    let state = node["viewerLatestReview"]["state"].as_str()?;
    match state {
        "APPROVED" => Some(ViewerReviewState::Approved),
        "CHANGES_REQUESTED" => Some(ViewerReviewState::ChangesRequested),
        "COMMENTED" => Some(ViewerReviewState::Commented),
        _ => None,
    }
}

fn parse_check_status(node: &serde_json::Value) -> Option<CheckStatus> {
    let commit_node = node["commits"]["nodes"].as_array()?.first()?;
    let state = commit_node["commit"]["statusCheckRollup"]["state"].as_str()?;

    match state {
        "SUCCESS" => Some(CheckStatus::Success),
        "FAILURE" | "ERROR" => Some(CheckStatus::Failure),
        _ => Some(CheckStatus::Pending),
    }
}

fn is_bot(review: &serde_json::Value) -> bool {
    review["author"]["__typename"].as_str() == Some("Bot")
}

/// Use GitHub's overall review decision when available. Required reviews must
/// not appear approved based on individual reviews. Without a decision, use
/// the latest approval or change request, then non-author comment reviews.
/// In that fallback, bot approvals and bot comments do not count.
fn parse_review_status(node: &serde_json::Value) -> Option<ReviewStatus> {
    match node["reviewDecision"].as_str() {
        Some("APPROVED") => return Some(ReviewStatus::Approved),
        Some("CHANGES_REQUESTED") => return Some(ReviewStatus::ChangesRequested),
        Some("REVIEW_REQUIRED") => return None,
        _ => {}
    }

    let decisive = node["reviews"]["nodes"].as_array().and_then(|nodes| {
        nodes
            .iter()
            .rev()
            .filter_map(|review| Some((review["state"].as_str()?, is_bot(review))))
            .find(|&(state, bot)| !(bot && state == "APPROVED"))
            .map(|(state, _)| state)
    });

    match decisive {
        Some("APPROVED") => return Some(ReviewStatus::Approved),
        Some("CHANGES_REQUESTED") => return Some(ReviewStatus::ChangesRequested),
        _ => {}
    }

    let author = node["author"]["login"].as_str().unwrap_or("");
    let has_comment_review = node["commentedReviews"]["nodes"]
        .as_array()?
        .iter()
        .filter(|review| !is_bot(review))
        .filter_map(|review| review["author"]["login"].as_str())
        .any(|login| !login.eq_ignore_ascii_case(author));

    has_comment_review.then_some(ReviewStatus::Commented)
}

/// True when anyone but the viewer approved in their latest approval or change
/// request. `latestOpinionatedReviews` holds one such review per reviewer and
/// skips comment reviews, so a later comment does not hide an approval. Bot
/// approvals do not count.
fn parse_approved_by_other(node: &serde_json::Value, username: &str) -> bool {
    node["latestOpinionatedReviews"]["nodes"]
        .as_array()
        .is_some_and(|reviews| {
            reviews.iter().any(|review| {
                let author = review["author"]["login"].as_str().unwrap_or("");
                review["state"].as_str() == Some("APPROVED")
                    && !is_bot(review)
                    && !author.eq_ignore_ascii_case(username)
            })
        })
}

fn parse_reviewer_logins(node: &serde_json::Value) -> Vec<String> {
    let Some(nodes) = node["reviewRequests"]["nodes"].as_array() else {
        return Vec::new();
    };

    nodes
        .iter()
        .filter_map(|n| n["requestedReviewer"]["login"].as_str())
        .map(String::from)
        .collect()
}

fn parse_assignee_logins(node: &serde_json::Value) -> Vec<String> {
    let Some(nodes) = node["assignees"]["nodes"].as_array() else {
        return Vec::new();
    };

    nodes
        .iter()
        .filter_map(|n| n["login"].as_str())
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_with_timeout_kills_a_command_that_runs_too_long() {
        let started = Instant::now();
        let mut cmd = Command::new("sleep");
        cmd.arg("10");

        let err = output_with_timeout(cmd, Duration::from_millis(200)).unwrap_err();

        assert!(err.contains("did not finish"), "unexpected error: {err}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn output_with_timeout_collects_output_larger_than_a_pipe_buffer() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "head -c 200000 /dev/zero; echo failed >&2; exit 3"]);

        let output = output_with_timeout(cmd, Duration::from_secs(10)).unwrap();

        assert_eq!(output.stdout.len(), 200_000);
        assert_eq!(output.stderr, b"failed\n");
        assert_eq!(output.status.code(), Some(3));
    }

    fn sample_response() -> String {
        r#"{
            "data": {
                "search": {
                    "nodes": [
                        {
                            "title": "Add feature",
                            "url": "https://github.com/org/repo/pull/1",
                            "number": 1,
                            "isDraft": false,
                            "repository": { "nameWithOwner": "org/repo" },
                            "author": { "login": "testuser" },
                            "reviewRequests": { "nodes": [] },
                            "assignees": { "nodes": [] },
                            "reviews": { "nodes": [{ "state": "APPROVED" }] },
                            "viewerLatestReview": null,
                            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
                            "mergeable": "MERGEABLE"
                        },
                        {
                            "title": "Review this",
                            "url": "https://github.com/org/repo/pull/2",
                            "number": 2,
                            "isDraft": false,
                            "repository": { "nameWithOwner": "org/repo" },
                            "author": { "login": "other" },
                            "reviewRequests": { "nodes": [{ "requestedReviewer": { "login": "testuser" } }] },
                            "assignees": { "nodes": [] },
                            "reviews": { "nodes": [] },
                            "viewerLatestReview": null,
                            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "PENDING" } } }] },
                            "mergeable": "CONFLICTING"
                        },
                        {
                            "title": "Assigned PR",
                            "url": "https://github.com/org/repo/pull/4",
                            "number": 4,
                            "isDraft": false,
                            "repository": { "nameWithOwner": "org/repo" },
                            "author": { "login": "someone" },
                            "reviewRequests": { "nodes": [] },
                            "assignees": { "nodes": [{ "login": "testuser" }] },
                            "reviews": { "nodes": [] },
                            "viewerLatestReview": null,
                            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
                            "mergeable": "MERGEABLE"
                        },
                        {
                            "title": "Commented PR",
                            "url": "https://github.com/org/repo/pull/3",
                            "number": 3,
                            "isDraft": false,
                            "repository": { "nameWithOwner": "org/repo" },
                            "author": { "login": "someone" },
                            "reviewRequests": { "nodes": [] },
                            "assignees": { "nodes": [] },
                            "reviews": { "nodes": [{ "state": "CHANGES_REQUESTED" }] },
                            "viewerLatestReview": { "state": "COMMENTED" },
                            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE" } } }] },
                            "mergeable": "MERGEABLE"
                        },
                        {
                            "title": "Bystander PR",
                            "url": "https://github.com/org/repo/pull/5",
                            "number": 5,
                            "isDraft": false,
                            "repository": { "nameWithOwner": "org/repo" },
                            "author": { "login": "someone" },
                            "reviewRequests": { "nodes": [] },
                            "assignees": { "nodes": [] },
                            "reviews": { "nodes": [] },
                            "viewerLatestReview": null,
                            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
                            "mergeable": "MERGEABLE"
                        },
                        {
                            "title": "Draft review request",
                            "url": "https://github.com/org/repo/pull/7",
                            "number": 7,
                            "isDraft": true,
                            "repository": { "nameWithOwner": "org/repo" },
                            "author": { "login": "someone" },
                            "reviewRequests": { "nodes": [{ "requestedReviewer": { "login": "testuser" } }] },
                            "assignees": { "nodes": [] },
                            "reviews": { "nodes": [] },
                            "viewerLatestReview": { "state": "COMMENTED" },
                            "commits": { "nodes": [] },
                            "mergeable": "MERGEABLE"
                        },
                        {
                            "title": "Already approved by me",
                            "url": "https://github.com/org/repo/pull/6",
                            "number": 6,
                            "isDraft": false,
                            "repository": { "nameWithOwner": "org/repo" },
                            "author": { "login": "someone" },
                            "reviewRequests": { "nodes": [] },
                            "assignees": { "nodes": [] },
                            "reviews": { "nodes": [{ "state": "APPROVED" }] },
                            "viewerLatestReview": { "state": "APPROVED" },
                            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
                            "mergeable": "MERGEABLE"
                        }
                    ]
                }
            }
        }"#
        .to_string()
    }

    #[test]
    fn classifies_prs_by_role() {
        let group = parse_response(&sample_response(), "testuser").unwrap();
        assert_eq!(group.mine.len(), 1);
        assert_eq!(group.mine[0].title, "Add feature");
        assert_eq!(group.assigned.len(), 1);
        assert_eq!(group.assigned[0].title, "Assigned PR");
        assert_eq!(group.needs_review.len(), 2);
        assert_eq!(group.needs_review[0].title, "Review this");
        assert_eq!(group.needs_review[1].title, "Commented PR");
    }

    #[test]
    fn drops_bystander_already_approved_and_draft_review_prs() {
        let group = parse_response(&sample_response(), "testuser").unwrap();
        let titles: Vec<&str> = group
            .mine
            .iter()
            .chain(&group.assigned)
            .chain(&group.needs_review)
            .map(|pr| pr.title.as_str())
            .collect();
        assert!(!titles.contains(&"Bystander PR"));
        assert!(!titles.contains(&"Already approved by me"));
        assert!(!titles.contains(&"Draft review request"));
    }

    #[test]
    fn keeps_draft_prs_that_are_mine_or_assigned() {
        let mut node: serde_json::Value =
            serde_json::from_str(&review_node("testuser", "", "", "")).unwrap();
        node["isDraft"] = true.into();
        let group = parse_single(&node.to_string(), "testuser");
        assert!(group.mine[0].is_draft);

        node["author"]["login"] = "other".into();
        node["assignees"] = serde_json::json!({ "nodes": [{ "login": "testuser" }] });
        let group = parse_single(&node.to_string(), "testuser");
        assert!(group.assigned[0].is_draft);
    }

    #[test]
    fn assigned_takes_precedence_over_needs_review_but_not_mine() {
        let json = r#"{
            "data": { "search": { "nodes": [
                {
                    "title": "Reviewer + assignee",
                    "url": "https://example.com/1",
                    "number": 1,
                    "isDraft": false,
                    "repository": { "nameWithOwner": "org/repo" },
                    "author": { "login": "other" },
                    "reviewRequests": { "nodes": [{ "requestedReviewer": { "login": "testuser" } }] },
                    "assignees": { "nodes": [{ "login": "testuser" }] },
                    "reviews": { "nodes": [] },
                    "viewerLatestReview": null,
                    "commits": { "nodes": [] },
                    "mergeable": "MERGEABLE"
                },
                {
                    "title": "Author of own PR",
                    "url": "https://example.com/2",
                    "number": 2,
                    "isDraft": false,
                    "repository": { "nameWithOwner": "org/repo" },
                    "author": { "login": "testuser" },
                    "reviewRequests": { "nodes": [] },
                    "assignees": { "nodes": [{ "login": "testuser" }] },
                    "reviews": { "nodes": [] },
                    "viewerLatestReview": null,
                    "commits": { "nodes": [] },
                    "mergeable": "MERGEABLE"
                }
            ] } }
        }"#;
        let group = parse_response(json, "testuser").unwrap();
        assert_eq!(group.mine.len(), 1);
        assert_eq!(group.mine[0].title, "Author of own PR");
        assert_eq!(group.assigned.len(), 1);
        assert_eq!(group.assigned[0].title, "Reviewer + assignee");
        assert_eq!(group.needs_review.len(), 0);
    }

    #[test]
    fn parses_check_status() {
        let group = parse_response(&sample_response(), "testuser").unwrap();
        assert_eq!(group.mine[0].check_status, Some(CheckStatus::Success));
        assert_eq!(
            group.needs_review[0].check_status,
            Some(CheckStatus::Pending)
        );
        assert_eq!(
            group.needs_review[1].check_status,
            Some(CheckStatus::Failure)
        );
    }

    #[test]
    fn parses_review_status() {
        let group = parse_response(&sample_response(), "testuser").unwrap();
        assert_eq!(group.mine[0].review_status, Some(ReviewStatus::Approved));
        assert_eq!(group.needs_review[0].review_status, None);
        assert_eq!(
            group.needs_review[1].review_status,
            Some(ReviewStatus::ChangesRequested)
        );
    }

    fn review_node(author: &str, reviews: &str, commented: &str, requested: &str) -> String {
        format!(
            r#"{{
                "title": "PR",
                "url": "https://example.com/1",
                "number": 1,
                "isDraft": false,
                "repository": {{ "nameWithOwner": "org/repo" }},
                "author": {{ "login": "{author}" }},
                "reviewRequests": {{ "nodes": [{requested}] }},
                "assignees": {{ "nodes": [] }},
                "reviews": {{ "nodes": [{reviews}] }},
                "commentedReviews": {{ "nodes": [{commented}] }},
                "viewerLatestReview": {{ "state": "CHANGES_REQUESTED" }},
                "commits": {{ "nodes": [] }},
                "mergeable": "MERGEABLE"
            }}"#
        )
    }

    fn parse_single(node: &str, username: &str) -> PullRequestGroup {
        let json = format!(r#"{{ "data": {{ "search": {{ "nodes": [{node}] }} }} }}"#);
        parse_response(&json, username).unwrap()
    }

    #[test]
    fn comment_review_from_other_user_is_commented() {
        let node = review_node("me", "", r#"{ "author": { "login": "reviewer" } }"#, "");
        let group = parse_single(&node, "me");
        assert_eq!(group.mine[0].review_status, Some(ReviewStatus::Commented));
    }

    #[test]
    fn author_comment_reviews_do_not_count() {
        let node = review_node("me", "", r#"{ "author": { "login": "Me" } }"#, "");
        let group = parse_single(&node, "me");
        assert_eq!(group.mine[0].review_status, None);
    }

    #[test]
    fn decisive_review_beats_comment_review() {
        let node = review_node(
            "me",
            r#"{ "state": "APPROVED" }"#,
            r#"{ "author": { "login": "reviewer" } }"#,
            "",
        );
        let group = parse_single(&node, "me");
        assert_eq!(group.mine[0].review_status, Some(ReviewStatus::Approved));
    }

    #[test]
    fn bot_comment_reviews_do_not_count() {
        let bot =
            r#"{ "author": { "__typename": "Bot", "login": "copilot-pull-request-reviewer" } }"#;
        let group = parse_single(&review_node("me", "", bot, ""), "me");
        assert_eq!(group.mine[0].review_status, None);
    }

    #[test]
    fn bot_approval_is_skipped_for_earlier_human_review() {
        let reviews = r#"{ "state": "CHANGES_REQUESTED", "author": { "__typename": "User" } },
            { "state": "APPROVED", "author": { "__typename": "Bot" } }"#;
        let group = parse_single(&review_node("me", reviews, "", ""), "me");
        assert_eq!(
            group.mine[0].review_status,
            Some(ReviewStatus::ChangesRequested)
        );

        let reviews = r#"{ "state": "APPROVED", "author": { "__typename": "Bot" } }"#;
        let group = parse_single(&review_node("me", reviews, "", ""), "me");
        assert_eq!(group.mine[0].review_status, None);
    }

    #[test]
    fn bot_change_request_counts() {
        let reviews = r#"{ "state": "APPROVED", "author": { "__typename": "User" } },
            { "state": "CHANGES_REQUESTED", "author": { "__typename": "Bot" } }"#;
        let group = parse_single(&review_node("me", reviews, "", ""), "me");
        assert_eq!(
            group.mine[0].review_status,
            Some(ReviewStatus::ChangesRequested)
        );
    }

    #[test]
    fn required_team_review_prevents_approved_status() {
        let reviews = r#"{ "state": "APPROVED", "author": { "__typename": "User" } },
            { "state": "APPROVED", "author": { "__typename": "User" } }"#;
        let requested =
            r#"{ "requestedReviewer": { "__typename": "Team", "slug": "members-experience" } }"#;
        let mut node: serde_json::Value =
            serde_json::from_str(&review_node("me", reviews, "", requested)).unwrap();
        node["reviewDecision"] = serde_json::json!("REVIEW_REQUIRED");

        let group = parse_single(&node.to_string(), "me");
        assert_eq!(group.mine[0].review_status, None);
    }

    #[test]
    fn review_decision_takes_precedence_over_individual_reviews() {
        let cases = [
            (
                "CHANGES_REQUESTED",
                "APPROVED",
                Some(ReviewStatus::ChangesRequested),
            ),
            (
                "APPROVED",
                "CHANGES_REQUESTED",
                Some(ReviewStatus::Approved),
            ),
            ("REVIEW_REQUIRED", "CHANGES_REQUESTED", None),
        ];
        for (decision, review, expected) in cases {
            let reviews =
                format!(r#"{{ "state": "{review}", "author": {{ "__typename": "User" }} }}"#);
            let mut node: serde_json::Value =
                serde_json::from_str(&review_node("me", &reviews, "", "")).unwrap();
            node["reviewDecision"] = serde_json::json!(decision);

            let group = parse_single(&node.to_string(), "me");
            assert_eq!(group.mine[0].review_status, expected, "{decision}");
        }
    }

    #[test]
    fn review_decision_does_not_need_individual_reviews() {
        let cases = [
            ("APPROVED", Some(ReviewStatus::Approved)),
            ("CHANGES_REQUESTED", Some(ReviewStatus::ChangesRequested)),
            ("REVIEW_REQUIRED", None),
        ];
        for (decision, expected) in cases {
            let mut node: serde_json::Value =
                serde_json::from_str(&review_node("me", "", "", "")).unwrap();
            node["reviewDecision"] = serde_json::json!(decision);

            let group = parse_single(&node.to_string(), "me");
            assert_eq!(group.mine[0].review_status, expected, "{decision}");
        }
    }

    #[test]
    fn null_review_decision_keeps_review_fallback() {
        let cases = [
            (
                r#"{ "state": "APPROVED", "author": { "__typename": "User" } }"#,
                "",
                Some(ReviewStatus::Approved),
            ),
            (
                r#"{ "state": "APPROVED", "author": { "__typename": "Bot" } }"#,
                "",
                None,
            ),
            (
                r#"{ "state": "CHANGES_REQUESTED", "author": { "__typename": "Bot" } }"#,
                "",
                Some(ReviewStatus::ChangesRequested),
            ),
            (
                "",
                r#"{ "author": { "__typename": "User", "login": "reviewer" } }"#,
                Some(ReviewStatus::Commented),
            ),
        ];
        for (reviews, comments, expected) in cases {
            let mut node: serde_json::Value =
                serde_json::from_str(&review_node("me", reviews, comments, "")).unwrap();
            node["reviewDecision"] = serde_json::Value::Null;

            let group = parse_single(&node.to_string(), "me");
            assert_eq!(group.mine[0].review_status, expected);
        }
    }

    #[test]
    fn records_viewer_review_request() {
        let requested = r#"{ "requestedReviewer": { "login": "TestUser" } }"#;
        let group = parse_single(&review_node("other", "", "", requested), "testuser");
        assert!(group.needs_review[0].viewer_review_requested);

        let group = parse_single(&review_node("other", "", "", ""), "testuser");
        assert!(!group.needs_review[0].viewer_review_requested);
    }

    #[test]
    fn parses_draft_and_conflicts() {
        let group = parse_response(&sample_response(), "testuser").unwrap();
        assert!(!group.mine[0].is_draft);
        assert!(!group.mine[0].has_conflicts);
        assert!(group.needs_review[0].has_conflicts);
    }

    #[test]
    fn only_a_known_mergeable_state_is_mergeable() {
        let mut node: serde_json::Value =
            serde_json::from_str(&review_node("me", "", "", "")).unwrap();
        assert!(parse_single(&node.to_string(), "me").mine[0].is_mergeable);

        for state in ["UNKNOWN", "CONFLICTING"] {
            node["mergeable"] = state.into();
            assert!(!parse_single(&node.to_string(), "me").mine[0].is_mergeable);
        }
    }

    #[test]
    fn approval_counts_only_from_someone_else() {
        let approved_by_other = |reviews: &str| {
            let mut node: serde_json::Value =
                serde_json::from_str(&review_node("other", "", "", "")).unwrap();
            node["latestOpinionatedReviews"] =
                serde_json::from_str(&format!(r#"{{ "nodes": [{reviews}] }}"#)).unwrap();
            parse_single(&node.to_string(), "me").needs_review[0].approved_by_other
        };
        let review = |login: &str, typename: &str, state: &str| {
            format!(
                r#"{{ "state": "{state}", "author": {{ "__typename": "{typename}", "login": "{login}" }} }}"#
            )
        };

        assert!(!approved_by_other(""));
        assert!(!approved_by_other(&review("Me", "User", "APPROVED")));
        assert!(!approved_by_other(&review("ci", "Bot", "APPROVED")));
        assert!(!approved_by_other(&review(
            "reviewer",
            "User",
            "CHANGES_REQUESTED"
        )));
        assert!(approved_by_other(&review("reviewer", "User", "APPROVED")));
        assert!(approved_by_other(&format!(
            "{}, {}",
            review("me", "User", "APPROVED"),
            review("reviewer", "User", "APPROVED")
        )));
    }

    #[test]
    fn parses_merge_queue_flag() {
        let mut node: serde_json::Value =
            serde_json::from_str(&review_node("me", "", "", "")).unwrap();
        assert!(!parse_single(&node.to_string(), "me").mine[0].in_merge_queue);

        node["isInMergeQueue"] = true.into();
        assert!(parse_single(&node.to_string(), "me").mine[0].in_merge_queue);
    }

    #[test]
    fn parses_auto_merge_flag() {
        let mut node: serde_json::Value =
            serde_json::from_str(&review_node("me", "", "", "")).unwrap();
        assert!(!parse_single(&node.to_string(), "me").mine[0].auto_merge_enabled);

        node["autoMergeRequest"] = serde_json::Value::Null;
        assert!(!parse_single(&node.to_string(), "me").mine[0].auto_merge_enabled);

        node["autoMergeRequest"] = serde_json::json!({ "enabledAt": "2026-11-27T10:00:00Z" });
        assert!(parse_single(&node.to_string(), "me").mine[0].auto_merge_enabled);
    }

    #[test]
    fn parses_stack_position() {
        let mut node: serde_json::Value =
            serde_json::from_str(&review_node("me", "", "", "")).unwrap();
        assert_eq!(parse_single(&node.to_string(), "me").mine[0].stack, None);

        node["stackEntry"] = serde_json::Value::Null;
        assert_eq!(parse_single(&node.to_string(), "me").mine[0].stack, None);

        node["stackEntry"] = serde_json::json!({ "position": 5, "stack": { "size": 7 } });
        assert_eq!(
            parse_single(&node.to_string(), "me").mine[0].stack,
            Some((5, 7))
        );
    }

    #[test]
    fn parses_stale_label() {
        let mut node: serde_json::Value =
            serde_json::from_str(&review_node("me", "", "", "")).unwrap();
        assert!(!parse_single(&node.to_string(), "me").mine[0].is_labelled_stale);

        node["labels"] = serde_json::json!({ "nodes": [{ "name": "bug" }] });
        assert!(!parse_single(&node.to_string(), "me").mine[0].is_labelled_stale);

        node["labels"] = serde_json::json!({ "nodes": [{ "name": "bug" }, { "name": "Stale" }] });
        assert!(parse_single(&node.to_string(), "me").mine[0].is_labelled_stale);
    }

    #[test]
    fn handles_missing_check_status() {
        let json = r#"{
            "data": { "search": { "nodes": [{
                "title": "No checks",
                "url": "https://example.com/1",
                "number": 1,
                "isDraft": false,
                "repository": { "nameWithOwner": "org/repo" },
                "author": { "login": "user" },
                "reviewRequests": { "nodes": [] },
                "assignees": { "nodes": [] },
                "reviews": { "nodes": [] },
                "viewerLatestReview": null,
                "commits": { "nodes": [{ "commit": { "statusCheckRollup": null } }] },
                "mergeable": "UNKNOWN"
            }] } }
        }"#;
        let group = parse_response(json, "user").unwrap();
        assert_eq!(group.mine[0].check_status, None);
    }

    #[test]
    fn username_matching_is_case_insensitive() {
        let json = r#"{
            "data": { "search": { "nodes": [{
                "title": "My PR",
                "url": "https://example.com/1",
                "number": 1,
                "isDraft": false,
                "repository": { "nameWithOwner": "org/repo" },
                "author": { "login": "TestUser" },
                "reviewRequests": { "nodes": [] },
                "reviews": { "nodes": [] },
                "commits": { "nodes": [] },
                "mergeable": "MERGEABLE"
            }] } }
        }"#;
        let group = parse_response(json, "testuser").unwrap();
        assert_eq!(group.mine.len(), 1);
    }
}
