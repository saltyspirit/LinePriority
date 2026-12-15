mod common;

use common::{issue, snapshot};
use sha2::{Digest, Sha256};

#[test]
fn project_refuses_disagreeing_execution_sequences_for_unprioritized_issues() {
    let issues = (1..=5)
        .map(|number| {
            let mut item = issue(
                &number.to_string(),
                &format!("T-{number}"),
                0,
                6.0 - f64::from(number),
            );
            item.priority_sort_order = f64::from(number);
            item
        })
        .collect();
    let error = snapshot(issues, &[]).plan(&[]).unwrap_err();
    let message = error.to_string();
    assert!(message.contains("execution order conflict in project project"));
    assert!(message.contains("T-1") && message.contains("T-5"));
}

#[test]
fn blockers_inherit_urgency_and_ready_issues_keep_rank_order() {
    let a = issue("a", "T-1", 0, 40.0);
    let b = issue("b", "T-2", 1, 10.0);
    let c = issue("c", "T-3", 1, 20.0);
    let d = issue("d", "T-4", 0, 30.0);
    let snapshot = snapshot(vec![d, c, b, a], &[("a", "b")]);

    let plan = snapshot.plan(&[]).unwrap();

    assert_eq!(
        plan.order
            .iter()
            .map(|issue| (issue.identifier.as_str(), issue.priority))
            .collect::<Vec<_>>(),
        [("T-3", 1), ("T-1", 1), ("T-2", 1), ("T-4", 0)]
    );
    let promotion = plan.changes.iter().find(|change| change.id == "a").unwrap();
    assert_eq!(promotion.priority, Some(1));
}

#[test]
fn three_issue_chain_promotes_both_blockers_and_orders_them_first() {
    let a = issue("a", "T-1", 0, 30.0);
    let b = issue("b", "T-2", 4, 20.0);
    let c = issue("c", "T-3", 1, 10.0);
    let plan = snapshot(vec![c, b, a], &[("a", "b"), ("b", "c")])
        .plan(&[])
        .unwrap();

    assert_eq!(
        plan.order
            .iter()
            .map(|issue| (issue.identifier.as_str(), issue.priority))
            .collect::<Vec<_>>(),
        [("T-1", 1), ("T-2", 1), ("T-3", 1)]
    );
    assert_eq!(
        plan.changes
            .iter()
            .filter_map(|change| change
                .priority
                .map(|priority| (change.id.as_str(), priority)))
            .collect::<Vec<_>>(),
        [("a", 1), ("b", 1)]
    );
}

#[test]
fn archived_snapshot_cannot_be_planned() {
    let mut snapshot = snapshot(vec![], &[]);
    snapshot.project.archived_at = Some("archived".into());

    let error = snapshot.plan(&[]).unwrap_err();

    assert_eq!(error.to_string(), "project project is archived");
}

#[test]
fn ranking_retains_a_longest_subsequence_in_both_fields() {
    let a = issue("a", "T-1", 0, 100.0);
    let mut b = issue("b", "T-2", 2, 400.0);
    b.priority_sort_order = 200.0;
    let mut c = issue("c", "T-3", 3, 200.0);
    c.priority_sort_order = 300.0;
    let mut d = issue("d", "T-4", 1, 300.0);
    d.priority_sort_order = 50.0;
    let plan = snapshot(vec![a, b, c, d], &[("a", "b"), ("b", "c"), ("c", "d")])
        .plan(&[])
        .unwrap();

    let rank_changes: Vec<_> = plan
        .changes
        .iter()
        .filter(|change| change.sort_order.is_some() || change.priority_sort_order.is_some())
        .collect();
    assert_eq!(
        rank_changes
            .iter()
            .map(|change| change.id.as_str())
            .collect::<Vec<_>>(),
        ["b", "d"]
    );
    assert_eq!(rank_changes[0].sort_order, Some(150.0));
    assert_eq!(rank_changes[0].priority_sort_order, None);
    assert_eq!(rank_changes[1].sort_order, None);
    assert!(rank_changes[1].priority_sort_order.unwrap() > 300.0);
}

#[test]
fn a_locked_blocker_causes_a_conflict_if_promotion_is_required() {
    let a = issue("a", "T-1", 4, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let error = snapshot(vec![a, b], &[("a", "b")])
        .plan(&["t-1".into()])
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("locked priority conflict for T-1")
    );
}

#[test]
fn rejects_an_open_external_blocker_but_ignores_a_closed_one() {
    let a = issue("a", "T-1", 1, 10.0);
    let b = issue("b", "OTHER-1", 4, 20.0);
    let mut snapshot = snapshot(vec![a, b], &[("b", "a")]);
    snapshot.issues.pop();
    snapshot.relations[0].issue.project.as_mut().unwrap().id = "elsewhere".into();

    let error = snapshot.plan(&[]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cross-project conflict: OTHER-1 blocks T-1")
    );

    snapshot.relations[0].issue.state.kind = "completed".into();
    assert!(snapshot.plan(&[]).unwrap().changes.is_empty());
}

#[test]
fn rejects_cycles_even_if_they_have_no_priority() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 0, 20.0);
    let result = snapshot(vec![a, b], &[("a", "b"), ("b", "a")]).plan(&[]);
    assert!(result.unwrap_err().to_string().contains("cycle"));
}

#[test]
fn closed_and_archived_issues_never_appear_in_changes_or_order() {
    let a = issue("a", "T-1", 0, 10.0);
    let mut skipped = Vec::new();
    for state in ["completed", "canceled", "duplicate", "started"] {
        let mut b = issue(state, state, 1, 0.0);
        b.info.state.kind = state.into();
        if state == "started" {
            b.info.archived_at = Some("archived".into());
        }
        skipped.push(b);
    }
    let edges: Vec<_> = skipped
        .iter()
        .map(|issue| ("a", issue.info.id.as_str()))
        .collect();
    let mut issues = skipped.clone();
    issues.push(a);
    let plan = snapshot(issues, &edges).plan(&[]).unwrap();

    assert_eq!(plan.order.len(), 1);
    assert_eq!(plan.order[0].identifier, "T-1");
    assert!(plan.changes.is_empty());
}

#[test]
fn narrow_gaps_still_leave_finite_strictly_increasing_ranks() {
    let max = f64::MAX;
    let a = issue("a", "T-1", 1, max.next_down());
    let b = issue("b", "T-2", 1, max);
    let c = issue("c", "T-3", 1, max.next_down());
    let d = issue("d", "T-4", 1, max);
    let mut snapshot = snapshot(vec![a, b, c, d], &[("a", "b"), ("b", "c"), ("c", "d")]);

    let plan = snapshot.plan(&[]).unwrap();

    assert_eq!(plan.changes.len(), 2);
    for change in plan.changes {
        let issue = snapshot
            .issues
            .iter_mut()
            .find(|issue| issue.info.id == change.id)
            .unwrap();
        issue.sort_order = change.sort_order.unwrap();
        issue.priority_sort_order = change.priority_sort_order.unwrap();
        assert!(issue.sort_order.is_finite() && issue.priority_sort_order.is_finite());
    }
    assert!(
        snapshot
            .issues
            .windows(2)
            .all(|pair| pair[0].sort_order < pair[1].sort_order)
    );
    assert!(snapshot.plan(&[]).unwrap().changes.is_empty());
}

#[test]
fn digest_is_independent_of_issue_and_relation_order_and_signed_zero() {
    let a = issue("a", "T-1", 1, 0.0);
    let b = issue("b", "T-2", 1, 10.0);
    let c = issue("c", "T-3", 1, 20.0);
    let original = snapshot(vec![a, b, c], &[("a", "b"), ("b", "c")]);
    let mut reordered = original.clone();
    reordered.issues[0].sort_order = -0.0;
    reordered.issues[0].priority_sort_order = -0.0;
    reordered.issues.reverse();
    reordered.relations.reverse();

    let plan = original.plan(&["T-1".into(), "T-2".into()]).unwrap();
    let normalized = reordered
        .plan(&["t-2".into(), "t-1".into(), "T-2".into()])
        .unwrap();

    assert_eq!(plan.digest, normalized.digest);
    assert_ne!(plan.digest, original.plan(&[]).unwrap().digest);
}

#[test]
fn digest_includes_proposed_order_and_changes() {
    let a = issue("a", "T-1", 0, 20.0);
    let b = issue("b", "T-2", 1, 10.0);
    let snapshot = snapshot(vec![a, b], &[("a", "b")]);
    let mut plan = snapshot.plan(&["T-2".into()]).unwrap();
    let digest = |order: &[_], changes: &[_]| {
        let payload = ("linepriority/v2", &snapshot, &plan.locks, order, changes);
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&payload).unwrap())
        )
    };

    assert_eq!(plan.digest, digest(&plan.order, &plan.changes));
    plan.order.reverse();
    assert_ne!(plan.digest, digest(&plan.order, &plan.changes));
    plan.order.reverse();
    plan.changes[0].priority = Some(2);
    assert_ne!(plan.digest, digest(&plan.order, &plan.changes));
}

#[test]
fn priority_rank_can_be_reused_across_priority_groups() {
    let a = issue("a", "T-1", 1, 10.0);
    let mut b = issue("b", "T-2", 2, 20.0);
    b.priority_sort_order = a.priority_sort_order;
    let plan = snapshot(vec![a, b], &[]).plan(&[]).unwrap();

    assert!(plan.changes.is_empty());
}
