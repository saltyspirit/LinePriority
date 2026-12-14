use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{Change, Issue, Plan, Project, Relation, Snapshot, nullable};

const ENDPOINT: &str = "https://api.linear.app/graphql";
const ISSUE_FIELDS: &str = "id identifier updatedAt archivedAt project { id } state { id type }";
const RANK_FIELDS: &str = "priority sortOrder prioritySortOrder";

/// The HTTP exchange boundary. Read and write logic use the same GraphQL envelope.
pub trait Transport {
    fn post(&mut self, request: &Value) -> Result<String>;
}

pub struct Http {
    agent: ureq::Agent,
    key: String,
}

impl Http {
    pub fn from_env() -> Result<Self> {
        let key = std::env::var("LINEAR_API_KEY").context("LINEAR_API_KEY is required")?;
        ensure!(!key.is_empty(), "LINEAR_API_KEY is empty");
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(true)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        Ok(Self { agent, key })
    }
}

impl Transport for Http {
    fn post(&mut self, request: &Value) -> Result<String> {
        let mut response = self
            .agent
            .post(ENDPOINT)
            .header("Authorization", self.key.as_str())
            .send_json(request)
            .map_err(|error| match error {
                ureq::Error::StatusCode(code) => anyhow::anyhow!("Linear HTTP {code}"),
                ureq::Error::Timeout(_) => {
                    anyhow::anyhow!("Linear HTTP request timed out")
                }
                _ => anyhow::anyhow!("Linear HTTP request failed"),
            })?;
        ensure!(
            response.status().is_success(),
            "Linear HTTP {}",
            response.status().as_u16()
        );
        response
            .body_mut()
            .read_to_string()
            .map_err(|_| anyhow::anyhow!("could not read Linear HTTP response"))
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Applied {
    pub project_id: String,
    pub digest: String,
    pub updated_issues: usize,
}

pub struct Linear<'a, T> {
    transport: &'a mut T,
}

impl<'a, T: Transport> Linear<'a, T> {
    pub fn new(transport: &'a mut T) -> Self {
        Self { transport }
    }

    pub fn plan(&mut self, project_id: &str, locks: &[String]) -> Result<Plan> {
        self.snapshot(project_id)?.plan(locks)
    }

    pub fn apply(&mut self, project_id: &str, digest: &str, locks: &[String]) -> Result<Applied> {
        let mut expected = self.snapshot(project_id)?;
        let plan = expected.plan(locks)?;
        ensure!(
            plan.digest == digest,
            "stale plan: supplied digest does not match the current snapshot, locks, and proposal"
        );
        let count = plan.changes.len();
        if count == 0 {
            return Ok(Applied {
                project_id: project_id.into(),
                digest: plan.digest,
                updated_issues: 0,
            });
        }

        for (confirmed, change) in plan.changes.iter().enumerate() {
            let index = expected
                .issues
                .binary_search_by(|issue| issue.info.id.cmp(&change.id))
                .expect("the plan only changes issues in its snapshot");
            let issue = &mut expected.issues[index];
            self.guard(issue).with_context(|| {
                format!(
                    "apply stopped before {} after {confirmed}/{count} confirmed updates",
                    change.identifier
                )
            })?;
            *issue = self.update(issue, change).with_context(|| format!(
                "apply stopped at {} after {confirmed}/{count} confirmed updates; this update may have taken effect",
                change.identifier
            ))?;
        }

        for relation in &mut expected.relations {
            for endpoint in [&mut relation.issue, &mut relation.related_issue] {
                if let Ok(index) = expected
                    .issues
                    .binary_search_by(|issue| issue.info.id.cmp(&endpoint.id))
                {
                    endpoint
                        .updated_at
                        .clone_from(&expected.issues[index].info.updated_at);
                }
            }
        }
        let verified = self.verify(&expected, locks).with_context(|| format!(
            "verification failed after {count}/{count} acknowledged updates; changes may have persisted"
        ))?;
        Ok(Applied {
            project_id: project_id.into(),
            digest: verified.digest,
            updated_issues: count,
        })
    }

    fn guard(&mut self, expected: &Issue) -> Result<()> {
        let query = format!(
            "query GuardIssue($id: String!) {{ issue(id: $id) {{ {ISSUE_FIELDS} {RANK_FIELDS} }} }}"
        );
        let actual: GuardData =
            self.request("GuardIssue", &query, json!({"id": expected.info.id}))?;
        ensure!(actual.issue == *expected, "issue changed before update");
        Ok(())
    }

    fn update(&mut self, before: &Issue, change: &Change) -> Result<Issue> {
        let mut desired = before.clone();
        let mut input = Map::new();
        if let Some(priority) = change.priority {
            desired.priority = priority;
            input.insert("priority".into(), json!(priority));
        }
        if let Some(rank) = change.sort_order {
            desired.sort_order = rank;
            input.insert("sortOrder".into(), json!(rank));
        }
        if let Some(rank) = change.priority_sort_order {
            desired.priority_sort_order = rank;
            input.insert("prioritySortOrder".into(), json!(rank));
        }
        let query = format!(
            "mutation UpdateIssue($id: String!, $input: IssueUpdateInput!) {{
                issueUpdate(id: $id, input: $input) {{
                    success issue {{ {ISSUE_FIELDS} {RANK_FIELDS} }}
                }}
            }}"
        );
        let data: UpdateData = self.request(
            "UpdateIssue",
            &query,
            json!({"id": change.id, "input": input}),
        )?;
        ensure!(
            data.issue_update.success,
            "Linear did not acknowledge the update"
        );
        let actual = data
            .issue_update
            .issue
            .context("Linear omitted the updated issue")?;
        actual.info.validate()?;
        desired.info.updated_at.clone_from(&actual.info.updated_at);
        ensure!(actual == desired, "Linear returned unexpected issue fields");
        Ok(actual)
    }

    fn verify(&mut self, expected: &Snapshot, locks: &[String]) -> Result<Plan> {
        let observed = self.snapshot(&expected.project.id)?;
        ensure!(
            observed.project == expected.project,
            "project metadata changed"
        );
        ensure!(
            observed.issues.len() == expected.issues.len(),
            "project membership changed"
        );
        for (actual, planned) in observed.issues.iter().zip(&expected.issues) {
            ensure!(
                *actual == *planned,
                "unexpected fields for {}",
                planned.info.identifier
            );
        }
        ensure!(
            observed.relations == expected.relations,
            "dependencies changed"
        );
        let plan = observed.plan(locks)?;
        ensure!(
            plan.changes.is_empty(),
            "the resulting order still requires changes"
        );
        Ok(plan)
    }

    fn request<R: DeserializeOwned>(
        &mut self,
        operation: &str,
        query: &str,
        variables: Value,
    ) -> Result<R> {
        let request = json!({"operationName": operation, "query": query, "variables": variables});
        let body = self
            .transport
            .post(&request)
            .with_context(|| format!("{operation} request failed"))?;
        let mut envelope: Map<String, Value> = serde_json::from_str(&body)
            .map_err(|_| anyhow::anyhow!("{operation} returned invalid JSON"))?;
        if let Some(errors) = envelope.remove("errors") {
            ensure!(
                errors.as_array().is_some_and(Vec::is_empty),
                "{operation} returned GraphQL errors"
            );
        }
        let data = envelope
            .remove("data")
            .with_context(|| format!("{operation} is missing GraphQL data"))?;
        serde_json::from_value(data)
            .map_err(|_| anyhow::anyhow!("{operation} returned missing or invalid fields"))
    }

    fn snapshot(&mut self, project_id: &str) -> Result<Snapshot> {
        let query = format!(
            "query ProjectIssues($project: String!, $after: String) {{
                project(id: $project) {{
                    id updatedAt archivedAt
                    issues(first: 50, after: $after, includeArchived: true) {{
                        nodes {{ {ISSUE_FIELDS} {RANK_FIELDS} }}
                        pageInfo {{ hasNextPage endCursor }}
                    }}
                }}
            }}"
        );
        let mut issues = Vec::new();
        let mut project = None;
        let mut cursor = Cursor::default();
        loop {
            let data: ProjectData = self.request(
                "ProjectIssues",
                &query,
                json!({"project": project_id, "after": cursor.after}),
            )?;
            let page = data.project;
            ensure!(
                page.info.id == project_id && !page.info.updated_at.is_empty(),
                "invalid project identity or timestamp"
            );
            page.info.ensure_active()?;
            if let Some(first) = &project {
                ensure!(*first == page.info, "project changed during pagination");
            } else {
                project = Some(page.info);
            }
            let more = cursor.advance(&page.issues)?;
            issues.extend(page.issues.nodes);
            if !more {
                break;
            }
        }
        issues.sort_unstable_by(|a, b| a.info.id.cmp(&b.info.id));
        ensure!(
            !issues
                .windows(2)
                .any(|pair| pair[0].info.id == pair[1].info.id),
            "duplicate issue in project pagination"
        );
        for issue in &issues {
            issue.info.validate()?;
            ensure!(
                issue.info.project_id() == Some(project_id),
                "issue {} moved outside the project",
                issue.info.identifier
            );
        }
        let relations = self.relations(&issues)?;
        Ok(Snapshot {
            project: project.context("missing project")?,
            issues,
            relations,
        })
    }

    fn relations(&mut self, issues: &[Issue]) -> Result<Vec<Relation>> {
        let mut pending = VecDeque::new();
        let mut open = BTreeSet::new();
        for issue in issues {
            if issue.info.is_open()? {
                open.insert(issue.info.id.as_str());
                for inverse in [false, true] {
                    pending.push_back(RelationPage {
                        issue,
                        inverse,
                        cursor: Cursor::default(),
                    });
                }
            }
        }
        let mut by_id = BTreeMap::new();
        while !pending.is_empty() {
            let batch: Vec<_> = pending.drain(..pending.len().min(8)).collect();
            let mut declarations = Vec::new();
            let mut fields = String::new();
            let mut variables = Map::new();
            for (i, request) in batch.iter().enumerate() {
                let connection = if request.inverse {
                    "inverseRelations"
                } else {
                    "relations"
                };
                declarations.push(format!("$id{i}: String!, $after{i}: String"));
                variables.insert(format!("id{i}"), json!(request.issue.info.id));
                variables.insert(format!("after{i}"), json!(request.cursor.after));
                write!(fields,
                    "r{i}: issue(id: $id{i}) {{
                        id updatedAt
                        links: {connection}(first: 20, after: $after{i}, includeArchived: true) {{
                            nodes {{ id updatedAt archivedAt type issue {{ ...Endpoint }} relatedIssue {{ ...Endpoint }} }}
                            pageInfo {{ hasNextPage endCursor }}
                        }}
                    }}"
                )?;
            }
            let query = format!(
                "query IssueRelations({}) {{ {fields} }} fragment Endpoint on Issue {{ {ISSUE_FIELDS} }}",
                declarations.join(", ")
            );
            let mut data: BTreeMap<String, RelationData> =
                self.request("IssueRelations", &query, Value::Object(variables))?;
            for (i, mut request) in batch.into_iter().enumerate() {
                let response = data
                    .remove(&format!("r{i}"))
                    .context("missing relation page")?;
                let expected = &request.issue.info;
                ensure!(
                    response.id == expected.id && response.updated_at == expected.updated_at,
                    "issue {} changed during dependency reads",
                    expected.identifier
                );
                let more = request.cursor.advance(&response.links)?;
                let bit = if request.inverse { 2 } else { 1 };
                for relation in response.links.nodes {
                    let owner = if request.inverse {
                        &relation.related_issue
                    } else {
                        &relation.issue
                    };
                    ensure!(
                        owner == expected,
                        "relation {} has inconsistent direction or issue metadata",
                        relation.id
                    );
                    let (known, seen) = by_id
                        .entry(relation.id.clone())
                        .or_insert_with(|| (relation.clone(), 0));
                    ensure!(
                        known == &relation && *seen & bit == 0,
                        "inconsistent or duplicate relation {}",
                        relation.id
                    );
                    *seen |= bit;
                }
                if more {
                    pending.push_back(request);
                }
            }
        }
        by_id
            .into_values()
            .map(|(relation, seen)| {
                if open.contains(relation.issue.id.as_str())
                    && open.contains(relation.related_issue.id.as_str())
                    && seen != 3
                {
                    bail!("relation {} is missing from one direction", relation.id);
                }
                Ok(relation)
            })
            .collect()
    }
}

#[derive(Default)]
struct Cursor {
    after: Option<String>,
    seen: BTreeSet<String>,
}

impl Cursor {
    fn advance<T>(&mut self, page: &Connection<T>) -> Result<bool> {
        if !page.page_info.has_next_page {
            return Ok(false);
        }
        let next = page
            .page_info
            .end_cursor
            .as_ref()
            .filter(|cursor| !cursor.is_empty())
            .context("missing next-page cursor")?;
        ensure!(
            !page.nodes.is_empty() && self.seen.insert(next.clone()),
            "pagination did not advance"
        );
        self.after = Some(next.clone());
        Ok(true)
    }
}

#[derive(Deserialize)]
struct Connection<T> {
    nodes: Vec<T>,
    #[serde(rename = "pageInfo")]
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    #[serde(deserialize_with = "nullable")]
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
struct ProjectData {
    project: ProjectPage,
}

#[derive(Deserialize)]
struct ProjectPage {
    #[serde(flatten)]
    info: Project,
    issues: Connection<Issue>,
}

struct RelationPage<'a> {
    issue: &'a Issue,
    inverse: bool,
    cursor: Cursor,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelationData {
    id: String,
    updated_at: String,
    links: Connection<Relation>,
}

#[derive(Deserialize)]
struct GuardData {
    issue: Issue,
}

#[derive(Deserialize)]
struct UpdateData {
    #[serde(rename = "issueUpdate")]
    issue_update: UpdatePayload,
}

#[derive(Deserialize)]
struct UpdatePayload {
    success: bool,
    issue: Option<Issue>,
}
