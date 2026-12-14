use linepriority::{Id, Issue, IssueRef, Project, Relation, Snapshot, State};

pub fn issue(id: &str, identifier: &str, priority: u8, rank: f64) -> Issue {
    Issue {
        info: IssueRef {
            id: id.into(),
            identifier: identifier.into(),
            updated_at: "initial".into(),
            archived_at: None,
            project: Some(Id {
                id: "project".into(),
            }),
            state: State {
                id: "open".into(),
                kind: "backlog".into(),
            },
        },
        priority,
        sort_order: rank,
        priority_sort_order: rank,
    }
}

pub fn snapshot(issues: Vec<Issue>, edges: &[(&str, &str)]) -> Snapshot {
    let get = |id| {
        issues
            .iter()
            .find(|issue| issue.info.id == id)
            .unwrap()
            .info
            .clone()
    };
    let relations = edges
        .iter()
        .enumerate()
        .map(|(index, (from, to))| Relation {
            id: index.to_string(),
            updated_at: "initial".into(),
            archived_at: None,
            kind: "blocks".into(),
            issue: get(*from),
            related_issue: get(*to),
        })
        .collect();
    Snapshot {
        project: Project {
            id: "project".into(),
            updated_at: "initial".into(),
            archived_at: None,
        },
        issues,
        relations,
    }
}
