use crate::types::*;

pub fn demo_pull_requests() -> PullRequestGroup {
    PullRequestGroup {
        mine: vec![
            auto_merging(make_pr(
                1,
                "demo/app",
                "Add user authentication",
                false,
                Some(CheckStatus::Success),
                Some(ReviewStatus::Approved),
                false,
            )),
            make_pr(
                2,
                "demo/app",
                "WIP: Refactor database layer",
                true,
                None,
                None,
                false,
            ),
            stacked(
                make_pr(
                    3,
                    "demo/api",
                    "Fix pagination endpoint",
                    false,
                    Some(CheckStatus::Failure),
                    None,
                    false,
                ),
                1,
                2,
            ),
            stacked(
                make_pr(
                    4,
                    "demo/api",
                    "Update dependencies",
                    false,
                    None,
                    None,
                    true,
                ),
                2,
                2,
            ),
            make_pr(
                5,
                "demo/web",
                "Add dark mode support",
                false,
                Some(CheckStatus::Pending),
                Some(ReviewStatus::Commented),
                false,
            ),
            queued(make_pr(
                6,
                "demo/web",
                "Tidy release notes",
                false,
                Some(CheckStatus::Success),
                Some(ReviewStatus::Approved),
                false,
            )),
        ],
        assigned: vec![
            make_pr(
                15,
                "demo/app",
                "Triage flaky integration tests",
                false,
                Some(CheckStatus::Failure),
                None,
                false,
            ),
            make_pr(
                16,
                "demo/api",
                "Investigate latency regression",
                false,
                None,
                None,
                false,
            ),
        ],
        needs_review: vec![
            re_requested(with_review(
                make_pr(
                    10,
                    "demo/lib",
                    "Improve error handling",
                    false,
                    None,
                    Some(ReviewStatus::ChangesRequested),
                    false,
                ),
                Some(ViewerReviewState::ChangesRequested),
            )),
            with_review(
                make_pr(
                    11,
                    "demo/lib",
                    "Add retry logic",
                    false,
                    Some(CheckStatus::Success),
                    None,
                    false,
                ),
                Some(ViewerReviewState::Commented),
            ),
            labelled_stale(make_pr(
                12,
                "demo/docs",
                "Update API documentation",
                false,
                None,
                None,
                false,
            )),
        ],
        hidden: Vec::new(),
    }
}

fn make_pr(
    number: u32,
    repo: &str,
    title: &str,
    is_draft: bool,
    check_status: Option<CheckStatus>,
    review_status: Option<ReviewStatus>,
    has_conflicts: bool,
) -> PullRequest {
    PullRequest {
        title: title.to_string(),
        url: format!("https://github.com/{repo}/pull/{number}"),
        number,
        repository: repo.to_string(),
        is_draft,
        check_status,
        review_status,
        viewer_review_state: None,
        viewer_review_requested: false,
        has_conflicts,
        is_mergeable: !has_conflicts,
        in_merge_queue: false,
        auto_merge_enabled: false,
        approved_by_other: false,
        stack: None,
        is_labelled_stale: false,
    }
}

fn with_review(pr: PullRequest, state: Option<ViewerReviewState>) -> PullRequest {
    PullRequest {
        viewer_review_state: state,
        ..pr
    }
}

fn re_requested(pr: PullRequest) -> PullRequest {
    PullRequest {
        viewer_review_requested: true,
        ..pr
    }
}

fn queued(pr: PullRequest) -> PullRequest {
    PullRequest {
        in_merge_queue: true,
        ..pr
    }
}

fn auto_merging(pr: PullRequest) -> PullRequest {
    PullRequest {
        auto_merge_enabled: true,
        ..pr
    }
}

fn labelled_stale(pr: PullRequest) -> PullRequest {
    PullRequest {
        is_labelled_stale: true,
        ..pr
    }
}

fn stacked(pr: PullRequest, position: u32, size: u32) -> PullRequest {
    PullRequest {
        stack: Some((position, size)),
        ..pr
    }
}
