mod common;

use std::collections::{BTreeMap, VecDeque};

use anyhow::Result;
use common::{issue, snapshot};
use linepriority::{Issue, Linear, TiePreference, Transport};
use serde_json::{Value, json};

#[derive(Default)]
struct Fixture(VecDeque<(&'static str, Value, Value)>);

impl Fixture {
    fn add(&mut self, operation: &'static str, variables: Value, data: Value) {
        self.0
            .push_back((operation, variables, json!({"data": data})));
    }

    fn guard(&mut self, issue: &Issue, project_archived_at: Option<&str>) {
        let mut data = json!(issue);
        data["projectGuard"] = json!({
            "id": issue.info.project.as_ref().unwrap().id,
            "updatedAt": "initial",
            "archivedAt": project_archived_at
        });
        self.add(
            "GuardIssue",
            json!({"id": issue.info.id}),
            json!({"issue": data}),
        );
    }
}

impl Transport for Fixture {
    fn post(&mut self, request: &Value) -> Result<String> {
        let (operation, variables, response) = self.0.pop_front().expect("unexpected request");
        assert_eq!(request["operationName"], operation);
        assert_eq!(request["variables"], variables);
        assert!(request["query"].as_str().unwrap().contains(operation));
        Ok(response.to_string())
    }
}

fn page(nodes: Value, next: Option<&str>) -> Value {
    json!({"nodes": nodes, "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}})
}

fn link_page(issue: &Issue, nodes: Value, next: Option<&str>) -> Value {
    json!({"id": issue.info.id, "updatedAt": issue.info.updated_at, "links": page(nodes, next)})
}

fn assigned(id: &str, project: &str, priority: u8, rank: f64) -> Issue {
    let mut issue = issue(id, &format!("T-{id}"), priority, rank);
    issue.info.project.as_mut().unwrap().id = project.into();
    issue
}

fn workspace_fixture(
    fixture: &mut Fixture,
    projects: &[(&str, &[Issue])],
    edges: &[(&str, &Issue, &Issue)],
) {
    let project = |id: &str| {
        json!({"id": id, "name": id, "updatedAt": "initial",
               "archivedAt": (id == "archived").then_some("archived")})
    };
    let (first, rest) = projects.split_at(1);
    for (group, cursor, next) in [
        (first, None, Some("projects-2")),
        (rest, Some("projects-2"), None),
    ] {
        let nodes: Vec<_> = group.iter().map(|(id, _)| project(id)).collect();
        fixture.add(
            "WorkspaceProjects",
            json!({"after": cursor}),
            json!({
                "organization": {"id": "org"}, "projects": page(json!(nodes), next)
            }),
        );
    }
    let mut projects = projects.to_vec();
    projects.sort_unstable_by_key(|&(id, _)| id);
    for (id, issues) in projects {
        if id == "archived" {
            continue;
        }
        let mut info = project(id);
        info["issues"] = page(json!(issues), None);
        fixture.add(
            "ProjectIssues",
            json!({"project": id, "after": null}),
            json!({"project": info}),
        );
        for batch in issues.chunks(4) {
            let mut vars = json!({});
            let mut links = json!({});
            for (index, issue) in batch.iter().enumerate() {
                for (offset, inverse) in [false, true].into_iter().enumerate() {
                    let i = index * 2 + offset;
                    vars[format!("id{i}")] = json!(issue.info.id);
                    vars[format!("after{i}")] = Value::Null;
                    let nodes: Vec<_> = edges.iter().filter(|(_, from, to)| {
                        issue.info.id == if inverse { &to.info.id } else { &from.info.id }.as_str()
                    }).map(|(id, from, to)| json!({
                        "id": id, "updatedAt": "initial", "archivedAt": null, "type": "blocks",
                        "issue": from.info, "relatedIssue": to.info
                    })).collect();
                    links[format!("r{i}")] = link_page(issue, json!(nodes), None);
                }
            }
            fixture.add("IssueRelations", vars, links);
        }
    }
}

#[test]
fn workspace_plans_a_cross_project_chain_and_keeps_empty_and_archived_projects() {
    let a = assigned("a", "one", 0, 30.0);
    let b = assigned("b", "two", 4, 20.0);
    let c = assigned("c", "three", 1, 10.0);
    let d = assigned("d", "unrelated", 1, 10.0);
    let mut fixture = Fixture::default();
    let mut projects = [
        ("two", std::slice::from_ref(&b)),
        ("one", std::slice::from_ref(&a)),
        ("three", std::slice::from_ref(&c)),
        ("archived", &[]),
        ("empty", &[]),
        ("unrelated", std::slice::from_ref(&d)),
    ];
    let edges = [("ab", &a, &b), ("bc", &b, &c)];
    workspace_fixture(&mut fixture, &projects, &edges);

    let plan = Linear::new(&mut fixture)
        .workspace_plan(&[], &BTreeMap::new())
        .unwrap();

    let report = serde_json::to_value(plan).unwrap();
    assert_eq!(report["organizationId"], "org");
    assert_eq!(report["projects"][0]["skipReason"], "archived");
    assert_eq!(report["projects"][1]["id"], "empty");
    assert_eq!(
        report["order"]
            .as_array()
            .unwrap()
            .iter()
            .map(|issue| {
                (
                    issue["id"].as_str().unwrap(),
                    issue["priority"].as_u64().unwrap(),
                )
            })
            .collect::<Vec<_>>(),
        [("a", 1), ("b", 1), ("c", 1), ("d", 1)]
    );
    assert_eq!(report["crossProjectEdges"].as_array().unwrap().len(), 2);
    assert!(
        report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|change| change["id"] != "d")
    );
    let rank = |issue: &Issue, field: &str, before: f64| {
        report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|change| change["id"] == issue.info.id)
            .and_then(|change| change[field].as_f64())
            .unwrap_or(before)
    };
    for field in ["sortOrder", "prioritySortOrder"] {
        assert!(rank(&a, field, 30.0) < rank(&b, field, 20.0));
        assert!(rank(&b, field, 20.0) < rank(&c, field, 10.0));
    }
    assert!(fixture.0.is_empty());

    projects.reverse();
    workspace_fixture(&mut fixture, &projects, &edges);
    let reordered = Linear::new(&mut fixture)
        .workspace_plan(&[], &BTreeMap::new())
        .unwrap();
    assert_eq!(report, serde_json::to_value(reordered).unwrap());
    assert!(fixture.0.is_empty());
}

fn workspace_pair(fixture: &mut Fixture, a: &Issue, b: &Issue) {
    workspace_fixture(
        fixture,
        &[
            ("two", std::slice::from_ref(b)),
            ("one", std::slice::from_ref(a)),
        ],
        &[("ab", a, b)],
    );
}

#[test]
fn workspace_places_an_already_urgent_blocker_ahead_in_both_rank_fields() {
    let a = assigned("a", "one", 1, 20.0);
    let b = assigned("b", "two", 4, 10.0);
    let mut fixture = Fixture::default();
    workspace_pair(&mut fixture, &a, &b);

    let plan = Linear::new(&mut fixture)
        .workspace_plan(&[], &BTreeMap::new())
        .unwrap();

    let ranks = |item: &Issue| {
        let change = plan.changes.iter().find(|change| change.id == item.info.id);
        assert!(change.is_none_or(|change| change.priority.is_none()));
        (
            change
                .and_then(|change| change.sort_order)
                .unwrap_or(item.sort_order),
            change
                .and_then(|change| change.priority_sort_order)
                .unwrap_or(item.priority_sort_order),
        )
    };
    let (a_manual, a_priority) = ranks(&a);
    let (b_manual, b_priority) = ranks(&b);
    assert!(a_manual < b_manual && a_priority < b_priority);
    assert!(fixture.0.is_empty());
}

#[test]
fn workspace_apply_verifies_both_endpoint_copies_and_reruns_without_writes() {
    let a = assigned("a", "one", 0, 10.0);
    let b = assigned("b", "two", 1, 20.0);
    let mut updated = a.clone();
    updated.priority = 1;
    updated.info.updated_at = "after update".into();
    let preferences = BTreeMap::new();
    let mut fixture = Fixture::default();
    workspace_pair(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();
    workspace_pair(&mut fixture, &a, &b);
    fixture.guard(&a, None);
    fixture.add(
        "UpdateIssue",
        json!({"id": "a", "input": {"priority": 1}}),
        json!({"issueUpdate": {"success": true, "issue": updated}}),
    );
    workspace_pair(&mut fixture, &updated, &b);
    workspace_pair(&mut fixture, &updated, &b);

    let mut client = Linear::new(&mut fixture);
    let applied = client
        .workspace_apply(&preview.digest, &[], &preferences)
        .unwrap();
    assert_eq!(applied.updated_issues, 1);
    assert_ne!(applied.digest, preview.digest);
    let repeated = client
        .workspace_apply(&applied.digest, &[], &preferences)
        .unwrap();
    assert_eq!(repeated.updated_issues, 0);
    assert!(fixture.0.is_empty());
}

#[test]
fn workspace_apply_stops_if_the_target_project_is_archived_after_preflight() {
    let a = assigned("a", "one", 0, 10.0);
    let b = assigned("b", "two", 1, 20.0);
    let preferences = BTreeMap::new();
    let mut fixture = Fixture::default();
    workspace_pair(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();
    workspace_pair(&mut fixture, &a, &b);
    fixture.guard(&a, Some("archived"));

    let error = Linear::new(&mut fixture)
        .workspace_apply(&preview.digest, &[], &preferences)
        .unwrap_err();
    assert!(error.to_string().contains("0/1 confirmed updates"));
    assert!(format!("{error:#}").contains("project one is archived"));
    assert!(fixture.0.is_empty());
}

#[test]
fn workspace_apply_reports_an_acknowledged_update_if_cross_project_verification_fails() {
    let a = assigned("a", "one", 0, 10.0);
    let b = assigned("b", "two", 1, 20.0);
    let mut updated = a.clone();
    updated.priority = 1;
    updated.info.updated_at = "after update".into();
    let preferences = BTreeMap::new();
    let mut fixture = Fixture::default();
    workspace_pair(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();
    workspace_pair(&mut fixture, &a, &b);
    fixture.guard(&a, None);
    fixture.add(
        "UpdateIssue",
        json!({"id": "a", "input": {"priority": 1}}),
        json!({"issueUpdate": {"success": true, "issue": updated}}),
    );
    workspace_pair(&mut fixture, &updated, &b);
    let endpoint = &mut fixture.0.back_mut().unwrap().2["data"]["r1"]["links"]["nodes"][0]["issue"];
    endpoint["updatedAt"] = json!(a.info.updated_at);

    let error = Linear::new(&mut fixture)
        .workspace_apply(&preview.digest, &[], &preferences)
        .unwrap_err();
    assert!(error.to_string().contains("1/1 acknowledged updates"));
    assert!(format!("{error:#}").contains("project two: dependencies changed"));
    assert!(fixture.0.is_empty());
}

#[test]
fn workspace_apply_refuses_a_digest_after_org_inventory_or_endpoint_changes() {
    let mut a = assigned("a", "one", 0, 10.0);
    let b = assigned("b", "two", 1, 20.0);
    let preferences = BTreeMap::new();
    let mut fixture = Fixture::default();
    workspace_pair(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();
    workspace_pair(&mut fixture, &a, &b);
    for entry in fixture.0.iter_mut().take(2) {
        entry.2["data"]["organization"]["id"] = json!("another-org");
    }

    let error = Linear::new(&mut fixture)
        .workspace_apply(&preview.digest, &[], &preferences)
        .unwrap_err();
    assert!(error.to_string().contains("stale plan"));
    assert!(fixture.0.is_empty());

    workspace_fixture(
        &mut fixture,
        &[
            ("one", std::slice::from_ref(&a)),
            ("two", std::slice::from_ref(&b)),
            ("empty", &[]),
        ],
        &[("ab", &a, &b)],
    );
    let error = Linear::new(&mut fixture)
        .workspace_apply(&preview.digest, &[], &preferences)
        .unwrap_err();
    assert!(error.to_string().contains("stale plan"));
    assert!(fixture.0.is_empty());

    a.info.updated_at = "concurrent edit".into();
    workspace_pair(&mut fixture, &a, &b);
    let error = Linear::new(&mut fixture)
        .workspace_apply(&preview.digest, &[], &preferences)
        .unwrap_err();
    assert!(error.to_string().contains("stale plan"));
    assert!(fixture.0.is_empty());
}

#[test]
fn workspace_refuses_cross_project_cycles_missing_directions_and_inconsistent_endpoints() {
    let a = assigned("a", "one", 0, 10.0);
    let b = assigned("b", "two", 1, 20.0);
    let preferences = BTreeMap::new();
    let mut fixture = Fixture::default();
    let projects = [
        ("one", std::slice::from_ref(&a)),
        ("two", std::slice::from_ref(&b)),
    ];
    workspace_fixture(&mut fixture, &projects, &[("ab", &a, &b), ("ba", &b, &a)]);
    let error = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap_err();
    assert!(error.to_string().contains("blocking dependency cycle"));
    assert!(fixture.0.is_empty());

    workspace_pair(&mut fixture, &a, &b);
    fixture.0.back_mut().unwrap().2["data"]["r1"]["links"]["nodes"] = json!([]);
    let error = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("missing from one direction for T-b")
    );
    assert!(fixture.0.is_empty());

    workspace_pair(&mut fixture, &a, &b);
    let endpoint = &mut fixture.0.back_mut().unwrap().2["data"]["r1"]["links"]["nodes"][0]["issue"];
    endpoint["updatedAt"] = json!("concurrent edit");
    let error = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap_err();
    let message = error.to_string();
    assert!(message.contains("inconsistent") && message.contains("ab"));
    assert!(fixture.0.is_empty());
}

#[test]
fn workspace_refuses_locked_promotions_and_open_blockers_outside_the_inventory() {
    let a = assigned("a", "one", 0, 10.0);
    let b = assigned("b", "two", 1, 20.0);
    let preferences = BTreeMap::new();
    let mut fixture = Fixture::default();
    workspace_pair(&mut fixture, &a, &b);
    let error = Linear::new(&mut fixture)
        .workspace_plan(&["t-a".into()], &preferences)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("locked priority conflict for T-a")
    );
    assert!(fixture.0.is_empty());

    workspace_fixture(
        &mut fixture,
        &[("two", std::slice::from_ref(&b)), ("empty", &[])],
        &[("ab", &a, &b)],
    );
    let error = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("open blocking endpoint outside active workspace snapshots")
    );
    assert!(fixture.0.is_empty());
}

#[test]
fn workspace_tie_preferences_do_not_override_urgency_or_blockers() {
    let mut a = assigned("a", "one", 0, 30.0);
    a.priority_sort_order = 10.0;
    let mut b = assigned("b", "one", 0, 10.0);
    b.priority_sort_order = 30.0;
    let mut c = assigned("c", "two", 0, 20.0);
    c.priority_sort_order = 40.0;
    let mut d = assigned("d", "two", 0, 40.0);
    d.priority_sort_order = 20.0;
    let urgent = assigned("urgent", "one", 1, 50.0);
    let one = [a.clone(), b.clone(), urgent];
    let two = [c, d.clone()];
    let mut fixture = Fixture::default();
    workspace_fixture(
        &mut fixture,
        &[("one", &one), ("two", &two)],
        &[("ba", &b, &a), ("ad", &a, &d)],
    );
    let preferences = BTreeMap::from([
        ("one".into(), TiePreference::Priority),
        ("two".into(), TiePreference::Manual),
    ]);

    let plan = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();

    assert!(plan.applicable);
    assert_eq!(plan.conflicts.len(), 2);
    assert_eq!(
        plan.order
            .iter()
            .map(|item| item.issue.id.as_str())
            .collect::<Vec<_>>(),
        ["urgent", "c", "b", "a", "d"]
    );
    assert!(fixture.0.is_empty());
}

#[test]
fn workspace_preferences_keep_slots_when_urgency_breaks_an_original_tie() {
    let mut a = assigned("a", "one", 0, 10.0);
    a.priority_sort_order = 30.0;
    let mut b = assigned("b", "one", 0, 30.0);
    b.priority_sort_order = 10.0;
    let c = assigned("c", "two", 1, 40.0);
    let d = assigned("d", "two", 0, 20.0);
    let mut fixture = Fixture::default();
    workspace_fixture(
        &mut fixture,
        &[("one", &[a.clone(), b]), ("two", &[c.clone(), d])],
        &[("ac", &a, &c)],
    );
    let preferences = BTreeMap::from([("one".into(), TiePreference::Priority)]);

    let plan = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();

    assert_eq!(
        plan.order
            .iter()
            .map(|item| item.issue.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "c", "d", "b"]
    );
}

#[test]
fn workspace_requires_a_preference_for_the_five_issue_order_conflict() {
    let mut issues: Vec<_> = (1..=5)
        .map(|number| {
            let mut item = assigned(&format!("book-{number}"), "one", 0, 6.0 - f64::from(number));
            item.priority_sort_order = f64::from(number);
            item
        })
        .collect();
    issues.push(assigned("urgent", "one", 1, 100.0));
    let mut fixture = Fixture::default();
    let projects = [("one", issues.as_slice()), ("empty", &[])];
    let mut preferences = BTreeMap::new();

    workspace_fixture(&mut fixture, &projects, &[]);
    let unresolved = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();
    assert!(!unresolved.applicable);
    assert!(unresolved.changes.is_empty());
    assert_eq!(unresolved.conflicts[0].project_id, "one");
    assert_eq!(unresolved.conflicts[0].priority, 0);
    assert_eq!(unresolved.conflicts[0].manual_order[0], "T-book-5");
    assert_eq!(unresolved.conflicts[0].priority_order[0], "T-book-1");

    workspace_fixture(&mut fixture, &projects, &[]);
    let error = Linear::new(&mut fixture)
        .workspace_apply(&unresolved.digest, &[], &preferences)
        .unwrap_err();
    assert!(error.to_string().contains("unresolved execution order"));

    preferences.insert("one".into(), TiePreference::Priority);
    workspace_fixture(&mut fixture, &projects, &[]);
    let priority = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();
    assert!(priority.applicable);
    assert_eq!(
        priority.conflicts[0].preference,
        Some(TiePreference::Priority)
    );
    assert_eq!(
        priority
            .order
            .iter()
            .map(|item| item.issue.id.as_str())
            .collect::<Vec<_>>(),
        ["urgent", "book-1", "book-2", "book-3", "book-4", "book-5"]
    );
    assert!(
        priority
            .changes
            .iter()
            .all(|change| change.priority.is_none() && change.priority_sort_order.is_none())
    );

    preferences.insert("one".into(), TiePreference::Manual);
    workspace_fixture(&mut fixture, &projects, &[]);
    let manual = Linear::new(&mut fixture)
        .workspace_plan(&[], &preferences)
        .unwrap();
    assert_eq!(manual.order[1].issue.id, "book-5");
    assert_ne!(manual.digest, priority.digest);
    workspace_fixture(&mut fixture, &projects, &[]);
    let error = Linear::new(&mut fixture)
        .workspace_apply(&priority.digest, &[], &preferences)
        .unwrap_err();
    assert!(error.to_string().contains("stale plan"));
    assert!(fixture.0.is_empty());
}

fn project_fixture(fixture: &mut Fixture, a: &Issue, b: &Issue) {
    let source = snapshot(vec![a.clone(), b.clone()], &[("a", "b")]);
    let project = serde_json::to_value(source.project).unwrap();
    let relation = &source.relations[0];
    for (issue, cursor, next) in [(a, None, Some("issues-2")), (b, Some("issues-2"), None)] {
        let mut project = project.clone();
        project["issues"] = page(json!([issue]), next);
        fixture.add(
            "ProjectIssues",
            json!({"project": "project", "after": cursor}),
            json!({"project": project}),
        );
    }
    let another = json!({
        "id": "related", "updatedAt": "initial", "archivedAt": null, "type": "related",
        "issue": a.info, "relatedIssue": b.info
    });
    fixture.add(
        "IssueRelations",
        json!({
            "id0": "a", "after0": null, "id1": "a", "after1": null,
            "id2": "b", "after2": null, "id3": "b", "after3": null
        }),
        json!({
            "r0": link_page(a, json!([another]), Some("out-2")),
            "r1": link_page(a, json!([]), None),
            "r2": link_page(b, json!([]), None),
            "r3": link_page(b, json!([another]), Some("in-2"))
        }),
    );
    fixture.add(
        "IssueRelations",
        json!({
            "id0": "a", "after0": "out-2", "id1": "b", "after1": "in-2"
        }),
        json!({
            "r0": link_page(a, json!([relation]), None),
            "r1": link_page(b, json!([relation]), None)
        }),
    );
}

#[test]
fn plans_after_paginating_issues_and_both_relation_directions() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);

    let plan = Linear::new(&mut fixture).plan("project", &[]).unwrap();

    assert!(fixture.0.is_empty());
    assert_eq!(plan.order[1].blocked_by, ["T-1"]);
    assert_eq!(plan.changes.len(), 1);
    assert_eq!(plan.changes[0].priority, Some(1));
}

#[test]
fn plan_and_apply_stop_as_soon_as_the_project_is_archived() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture).plan("project", &[]).unwrap();
    assert!(!preview.changes.is_empty());

    project_fixture(&mut fixture, &a, &b);
    let mut archived = fixture.0.pop_front().unwrap();
    archived.2["data"]["project"]["archivedAt"] = json!("archived");
    fixture.0 = VecDeque::from([archived.clone(), archived]);

    let mut client = Linear::new(&mut fixture);
    let plan_error = client.plan("project", &[]).unwrap_err();
    let apply_error = client.apply("project", &preview.digest, &[]).unwrap_err();

    assert_eq!(plan_error.to_string(), "project project is archived");
    assert_eq!(apply_error.to_string(), "project project is archived");
    assert!(fixture.0.is_empty());
}

#[test]
fn apply_rejects_a_stale_digest_when_only_updated_at_changed() {
    let mut a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture).plan("project", &[]).unwrap();
    a.info.updated_at = "concurrent edit".into();
    project_fixture(&mut fixture, &a, &b);

    let error = Linear::new(&mut fixture)
        .apply("project", &preview.digest, &[])
        .unwrap_err();

    assert!(error.to_string().contains("stale plan"));
    assert!(fixture.0.is_empty());
}

#[test]
fn apply_writes_only_planned_fields_then_verifies_and_repeats_without_writes() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut updated = a.clone();
    updated.priority = 1;
    updated.info.updated_at = "after update".into();
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture).plan("project", &[]).unwrap();
    project_fixture(&mut fixture, &a, &b);
    fixture.guard(&a, None);
    fixture.add(
        "UpdateIssue",
        json!({"id": "a", "input": {"priority": 1}}),
        json!({"issueUpdate": {"success": true, "issue": updated}}),
    );
    project_fixture(&mut fixture, &updated, &b);
    project_fixture(&mut fixture, &updated, &b);

    let mut client = Linear::new(&mut fixture);
    let applied = client.apply("project", &preview.digest, &[]).unwrap();
    assert_eq!(applied.updated_issues, 1);
    assert_ne!(applied.digest, preview.digest);
    let repeated = client.apply("project", &applied.digest, &[]).unwrap();
    assert_eq!(repeated.updated_issues, 0);
    assert!(fixture.0.is_empty());
}

#[test]
fn dependency_change_during_apply_fails_verification() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut updated = a.clone();
    updated.priority = 1;
    updated.info.updated_at = "after update".into();
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture).plan("project", &[]).unwrap();
    project_fixture(&mut fixture, &a, &b);
    fixture.guard(&a, None);
    fixture.add(
        "UpdateIssue",
        json!({"id": "a", "input": {"priority": 1}}),
        json!({"issueUpdate": {"success": true, "issue": updated}}),
    );
    project_fixture(&mut fixture, &updated, &b);
    let last = &mut fixture.0.back_mut().unwrap().2["data"];
    for field in ["r0", "r1"] {
        last[field]["links"]["nodes"] = json!([]);
    }

    let error = Linear::new(&mut fixture)
        .apply("project", &preview.digest, &[])
        .unwrap_err();

    assert!(format!("{error:#}").contains("dependencies changed"));
    assert!(error.to_string().contains("1/1 acknowledged updates"));
    assert!(fixture.0.is_empty());
}

#[test]
fn refuses_a_relation_missing_from_one_direction() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    fixture.0.back_mut().unwrap().2["data"]["r1"]["links"]["nodes"] = json!([]);

    let error = Linear::new(&mut fixture).plan("project", &[]).unwrap_err();

    assert!(error.to_string().contains("missing from one direction"));
    assert!(fixture.0.is_empty());
}

#[test]
fn refuses_partial_response_even_with_valid_data() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    let mut first = fixture.0.pop_front().unwrap();
    first.2["errors"] = json!([{"message": "partial result"}]);
    fixture.0 = VecDeque::from([first]);

    let error = Linear::new(&mut fixture).plan("project", &[]).unwrap_err();

    assert!(error.to_string().contains("GraphQL errors"));
    assert!(fixture.0.is_empty());
}

#[test]
fn stops_before_mutation_if_the_target_changes_after_snapshot() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut changed = a.clone();
    changed.info.updated_at = "concurrent edit".into();
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    let preview = Linear::new(&mut fixture).plan("project", &[]).unwrap();
    project_fixture(&mut fixture, &a, &b);
    fixture.guard(&changed, None);

    let error = Linear::new(&mut fixture)
        .apply("project", &preview.digest, &[])
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("before T-1 after 0/1 confirmed updates")
    );
    assert!(format!("{error:#}").contains("issue changed before update"));
    assert!(fixture.0.is_empty());
}

#[test]
fn refuses_a_missing_nullable_dependency_field() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    let relation = &mut fixture.0.back_mut().unwrap().2["data"]["r1"]["links"]["nodes"][0];
    relation["issue"]
        .as_object_mut()
        .unwrap()
        .remove("archivedAt");

    let error = Linear::new(&mut fixture).plan("project", &[]).unwrap_err();

    assert!(error.to_string().contains("missing or invalid fields"));
    assert!(fixture.0.is_empty());
}

#[test]
fn accepts_integral_priorities_encoded_as_graphql_floats() {
    let a = issue("a", "T-1", 0, 10.0);
    let b = issue("b", "T-2", 1, 20.0);
    let mut fixture = Fixture::default();
    project_fixture(&mut fixture, &a, &b);
    fixture.0[0].2["data"]["project"]["issues"]["nodes"][0]["priority"] = json!(0.0);
    fixture.0[1].2["data"]["project"]["issues"]["nodes"][0]["priority"] = json!(1.0);

    let plan = Linear::new(&mut fixture).plan("project", &[]).unwrap();

    assert_eq!(plan.changes[0].priority, Some(1));
    assert!(fixture.0.is_empty());
}
