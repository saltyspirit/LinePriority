mod common;

use std::collections::VecDeque;

use anyhow::Result;
use common::{issue, snapshot};
use linepriority::{Issue, Linear, Transport};
use serde_json::{Value, json};

#[derive(Default)]
struct Fixture(VecDeque<(&'static str, Value, Value)>);

impl Fixture {
    fn add(&mut self, operation: &'static str, variables: Value, data: Value) {
        self.0
            .push_back((operation, variables, json!({"data": data})));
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
    fixture.add("GuardIssue", json!({"id": "a"}), json!({"issue": a}));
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
    fixture.add("GuardIssue", json!({"id": "a"}), json!({"issue": a}));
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
    fixture.add("GuardIssue", json!({"id": "a"}), json!({"issue": changed}));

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
