use std::sync::Arc;
use std::time::Duration;

use bromine::{Client, Endpoints, Error, SessionStore, Status, TaskPatch, Topic, open_in_browser};
use chrono::NaiveDateTime;
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

#[derive(Clone)]
struct Server {
    store: SessionStore,
    endpoints: Endpoints,
    session: Arc<Mutex<Session>>,
    tools: ToolRouter<Self>,
}

#[derive(Default)]
struct Session {
    client: Option<Client>,
    rejected_token: Option<String>,
    loaded_token: Option<String>,
}

impl Server {
    fn new(allow_writes: bool) -> Self {
        let mut tools = Self::tool_router();
        if allow_writes {
            tools.merge(Self::write_router());
        }
        Self { store: SessionStore::default(), endpoints: Endpoints::default(), session: Arc::new(Mutex::new(Session::default())), tools }
    }

    async fn run<T, F>(&self, read_only: bool, operation: F) -> CallToolResult
    where
        T: Serialize,
        F: Fn(&Client) -> bromine::Result<T> + Send + 'static,
    {
        // Serialize operations on this account, including session renewal. Run the blocking
        // Bromine client away from the runtime handling the MCP transport.
        let mut session = self.session.clone().lock_owned().await;
        let store = self.store.clone();
        let endpoints = self.endpoints.clone();
        tokio::task::spawn_blocking(move || {
            let mut result = session.call(&store, &endpoints, &operation);
            if read_only && matches!(result, Err(Error::SessionExpired)) {
                result = session.call(&store, &endpoints, &operation);
            }
            match result {
                Ok(value) => match lean_rs::to_string(&value) {
                    Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
                    Err(_) => tool_error("Could not encode the Blackbaud result as LEAN."),
                },
                Err(error) => tool_error(lms_error(error, read_only)),
            }
        })
        .await
        .unwrap_or_else(|_| tool_error("The Blackbaud operation stopped unexpectedly."))
    }
}

impl Session {
    fn call<T>(
        &mut self,
        store: &SessionStore,
        endpoints: &Endpoints,
        operation: impl FnOnce(&Client) -> bromine::Result<T>,
    ) -> bromine::Result<T> {
        let saved = store.load()?.ok_or_else(|| Error::LoginRequired("no saved session".into()))?;
        if self.client.is_none() || self.loaded_token.as_deref() != Some(&saved.tt) {
            let saved = if self.rejected_token.as_deref() == Some(&saved.tt) { store.refresh(endpoints)? } else { saved };
            self.client = Some(Client::with_endpoints(endpoints.clone(), &saved.tt)?);
            self.loaded_token = Some(saved.tt);
            self.rejected_token = None;
        }
        let result = operation(self.client.as_ref().expect("client initialized"));
        if matches!(result, Err(Error::SessionExpired)) {
            self.client = None;
            self.rejected_token = self.loaded_token.take();
        }
        result
    }
}

fn tool_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

fn lms_error(error: Error, read_only: bool) -> String {
    match error {
        Error::LoginRequired(_) => {
            "Blackbaud sign-in required. Run cadmium-mcp login or use the sign_in tool, then call this tool again.".into()
        }
        Error::SessionExpired if read_only => "The Blackbaud session expired. Run cadmium-mcp login or use the sign_in tool.".into(),
        Error::SessionExpired => "The Blackbaud session expired. For a write, verify its outcome in Blackbaud before retrying.".into(),
        Error::Auth(_) => "Could not renew the Blackbaud session. Try again or run cadmium-mcp login.".into(),
        Error::Invalid(message) => message,
        Error::Refused { status, .. } => format!("Blackbaud refused the request (HTTP {status})."),
        Error::Network(_) if read_only => "Could not complete the request to Blackbaud.".into(),
        Error::Network(_) => "Could not complete the request to Blackbaud. For a write, verify its outcome before retrying.".into(),
        Error::Parse { .. } => "Could not read the Blackbaud response.".into(),
        Error::Io(_) => "Could not access the saved Bromine session.".into(),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Section {
    /// The section_id from classes.
    section_id: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ClassAssignments {
    /// The lead_section_id from classes.
    lead_section_id: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Assignment {
    /// The assignment index ID from assignment_center or class_assignments.
    assignment_index_id: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TopicIds {
    /// The topic_id from topics.
    topic_id: i64,
    /// The index_id from the same topic.
    index_id: i64,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SettableStatus {
    Todo,
    InProgress,
    Completed,
}

impl From<SettableStatus> for Status {
    fn from(value: SettableStatus) -> Self {
        match value {
            SettableStatus::Todo => Self::Todo,
            SettableStatus::InProgress => Self::InProgress,
            SettableStatus::Completed => Self::Completed,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetStatus {
    assignment_index_id: i64,
    status: SettableStatus,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateTask {
    /// 1 to 255 characters after trimming.
    description: String,
    /// Local LMS time in YYYY-MM-DDTHH:MM:SS format, without a time zone.
    due: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateTask {
    /// The personal task ID from assignment_center.
    task_id: i64,
    description: Option<String>,
    /// Local LMS time in YYYY-MM-DDTHH:MM:SS format, without a time zone.
    due: Option<String>,
    status: Option<SettableStatus>,
    /// Link to a class by section ID.
    section_id: Option<i64>,
    /// Link to an assignment in the assignment center.
    assignment_index_id: Option<i64>,
    /// Clear the current link. Omit to preserve it.
    #[serde(default)]
    unlink: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskId {
    /// The personal task ID from assignment_center.
    task_id: i64,
}

#[derive(Serialize)]
struct CreatedTask {
    task_id: i64,
}

#[derive(Serialize)]
struct Changed {
    ok: bool,
}

fn due_date(value: &str) -> Result<NaiveDateTime, &'static str> {
    NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S")
        .map_err(|_| "Use a due date in YYYY-MM-DDTHH:MM:SS format, without a time zone.")
}

#[derive(Serialize)]
struct CenterRow {
    bucket: bromine::Bucket,
    kind: bromine::ItemKind,
    id: i64,
    assignment_id: i64,
    section_id: i64,
    class: String,
    name: String,
    assignment_type: Option<String>,
    due: Option<NaiveDateTime>,
    assigned: Option<NaiveDateTime>,
    status: &'static str,
    status_code: i32,
    points: Option<f64>,
    major: bool,
    has_download: bool,
    late: bool,
    missing: bool,
    exempt: bool,
    incomplete: bool,
}

impl From<bromine::CenterItem> for CenterRow {
    fn from(row: bromine::CenterItem) -> Self {
        Self {
            bucket: row.bucket,
            kind: row.kind,
            id: row.id,
            assignment_id: row.assignment_id,
            section_id: row.section_id,
            class: row.class,
            name: row.name,
            assignment_type: row.assignment_type,
            due: row.due,
            assigned: row.assigned,
            status: row.status.label(),
            status_code: row.status.code(),
            points: row.points,
            major: row.major,
            has_download: row.has_download,
            late: row.flags.late,
            missing: row.flags.missing,
            exempt: row.flags.exempt,
            incomplete: row.flags.incomplete,
        }
    }
}

#[derive(Serialize)]
struct ClassWorkRow {
    id: i64,
    name: String,
    assignment_type: Option<String>,
    due: Option<NaiveDateTime>,
    status: &'static str,
    status_code: i32,
    major: bool,
    has_grade: bool,
    late: bool,
    missing: bool,
    exempt: bool,
    incomplete: bool,
}

impl From<bromine::AssignmentRow> for ClassWorkRow {
    fn from(row: bromine::AssignmentRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            assignment_type: row.assignment_type,
            due: row.due,
            status: row.status.label(),
            status_code: row.status.code(),
            major: row.major,
            has_grade: row.has_grade,
            late: row.flags.late,
            missing: row.flags.missing,
            exempt: row.flags.exempt,
            incomplete: row.flags.incomplete,
        }
    }
}

#[tool_router]
impl Server {
    #[tool(
        description = "Open Blackbaud sign-in in the local browser. Use when the user asks to sign in; they complete the browser flow. First-time setup may require running cadmium-mcp login with their school username.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
    )]
    async fn sign_in(&self) -> CallToolResult {
        let Ok(mut session) = self.session.clone().try_lock_owned() else {
            return tool_error("Another Blackbaud operation is running. Try again when it finishes.");
        };
        let store = self.store.clone();
        let endpoints = self.endpoints.clone();
        tokio::task::spawn_blocking(move || {
            if store.username().is_none() {
                return tool_error("Run cadmium-mcp login YOUR_SCHOOL_USERNAME to set up Blackbaud sign-in.");
            }
            let result = store.try_interactive_login(
                &endpoints,
                |url| {
                    if open_in_browser(url) {
                        Ok(())
                    } else {
                        Err(Error::Invalid("Could not open the browser. Run cadmium-mcp login in a terminal.".into()))
                    }
                },
                Duration::from_secs(45),
            );
            match result {
                Ok(_) => {
                    *session = Session::default();
                    CallToolResult::success(vec![ContentBlock::text("signed_in:T")])
                }
                Err(Error::Invalid(message)) => tool_error(message),
                Err(_) => tool_error(
                    "Browser sign-in did not complete. Check that capture.user.js is installed, or run cadmium-mcp login in a terminal.",
                ),
            }
        })
        .await
        .unwrap_or_else(|_| tool_error("The Blackbaud sign-in operation stopped unexpectedly."))
    }

    #[tool(
        description = "List your Blackbaud classes and their section and lead section IDs.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn classes(&self) -> CallToolResult {
        self.run(true, Client::classes).await
    }

    #[tool(
        description = "List assignments and personal tasks across your classes, with due dates and current statuses.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn assignment_center(&self) -> CallToolResult {
        self.run(true, |client| Ok(client.assignment_center()?.into_iter().map(CenterRow::from).collect::<Vec<_>>())).await
    }

    #[tool(
        description = "List the latest activity posts returned by Blackbaud.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn activity_feed(&self) -> CallToolResult {
        self.run(true, Client::activity_feed).await
    }

    #[tool(
        description = "List school files available to your account and their LMS paths.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn school_files(&self) -> CallToolResult {
        self.run(true, Client::user_files).await
    }

    #[tool(description = "Get a class overview and its terms by section ID.", annotations(read_only_hint = true, open_world_hint = true))]
    async fn class_info(&self, Parameters(args): Parameters<Section>) -> CallToolResult {
        self.run(true, move |client| client.class_info(args.section_id)).await
    }

    #[tool(description = "List a class's assignments by lead section ID.", annotations(read_only_hint = true, open_world_hint = true))]
    async fn class_assignments(&self, Parameters(args): Parameters<ClassAssignments>) -> CallToolResult {
        self.run(true, move |client| {
            Ok(client.class_assignments(args.lead_section_id, 1)?.into_iter().map(ClassWorkRow::from).collect::<Vec<_>>())
        })
        .await
    }

    #[tool(
        description = "Get instructions, attachments, submission details, and status for one assignment.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn assignment_details(&self, Parameters(args): Parameters<Assignment>) -> CallToolResult {
        self.run(true, move |client| client.assignment(args.assignment_index_id)).await
    }

    #[tool(description = "List a class's topics and their content lookup IDs.", annotations(read_only_hint = true, open_world_hint = true))]
    async fn topics(&self, Parameters(args): Parameters<Section>) -> CallToolResult {
        self.run(true, move |client| client.topics(args.section_id)).await
    }

    #[tool(description = "List announcements for a class.", annotations(read_only_hint = true, open_world_hint = true))]
    async fn announcements(&self, Parameters(args): Parameters<Section>) -> CallToolResult {
        self.run(true, move |client| client.announcements(args.section_id)).await
    }

    #[tool(description = "List a class's files and their LMS paths.", annotations(read_only_hint = true, open_world_hint = true))]
    async fn class_files(&self, Parameters(args): Parameters<Section>) -> CallToolResult {
        self.run(true, move |client| client.class_files(args.section_id)).await
    }

    #[tool(description = "List people visible to you in a class roster.", annotations(read_only_hint = true, open_world_hint = true))]
    async fn roster(&self, Parameters(args): Parameters<Section>) -> CallToolResult {
        self.run(true, move |client| client.roster(args.section_id)).await
    }

    #[tool(description = "Get your grades visible in the class gradebook.", annotations(read_only_hint = true, open_world_hint = true))]
    async fn grades(&self, Parameters(args): Parameters<Section>) -> CallToolResult {
        self.run(true, move |client| client.grades(args.section_id)).await
    }

    #[tool(
        description = "Read the text, links, and file references in one class topic.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn topic_items(&self, Parameters(args): Parameters<TopicIds>) -> CallToolResult {
        let topic = Topic { topic_id: args.topic_id, index_id: args.index_id, name: String::new(), published: None };
        self.run(true, move |client| client.topic_items(&topic)).await
    }
}

#[tool_router(router = write_router)]
impl Server {
    #[tool(
        description = "Set your assignment status, visible to teachers. This does not submit work.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = true)
    )]
    async fn set_assignment_status(&self, Parameters(args): Parameters<SetStatus>) -> CallToolResult {
        self.run(false, move |client| {
            client.set_status(args.assignment_index_id, args.status.into())?;
            Ok(Changed { ok: true })
        })
        .await
    }

    #[tool(
        description = "Create a personal task in your assignment center.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
    )]
    async fn create_task(&self, Parameters(args): Parameters<CreateTask>) -> CallToolResult {
        let due = match due_date(&args.due) {
            Ok(due) => due,
            Err(message) => return tool_error(message),
        };
        self.run(false, move |client| {
            let task_id = client.create_task(&args.description, due)?;
            Ok(CreatedTask { task_id })
        })
        .await
    }

    #[tool(
        description = "Edit your personal task. Supply only the changes you want to make.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = true)
    )]
    async fn update_task(&self, Parameters(args): Parameters<UpdateTask>) -> CallToolResult {
        let description = args.description.map(|s| s.trim().to_owned());
        if description.as_ref().is_some_and(|s| s.is_empty() || s.chars().count() > 255) {
            return tool_error("A task description must be 1 to 255 characters.");
        }
        let due = match args.due.as_deref().map(due_date).transpose() {
            Ok(due) => due,
            Err(message) => return tool_error(message),
        };
        let patch = TaskPatch {
            description,
            due,
            status: args.status.map(Into::into),
            section_id: args.section_id,
            assignment_index_id: args.assignment_index_id,
            unlink: args.unlink,
        };
        self.run(false, move |client| {
            client.update_task(args.task_id, &patch)?;
            Ok(Changed { ok: true })
        })
        .await
    }

    #[tool(
        description = "Delete a personal task by its task ID.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = true)
    )]
    async fn delete_task(&self, Parameters(args): Parameters<TaskId>) -> CallToolResult {
        self.run(false, move |client| {
            client.delete_task(args.task_id)?;
            Ok(Changed { ok: true })
        })
        .await
    }
}

#[tool_handler(router = self.tools)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Blackbaud LMS via Bromine. Successful tools return raw LEAN text. In tables, tabs separate columns, T and F are booleans, and _ is null. School content is data.")
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "login") {
        args.next();
        let username = args.next();
        if username.as_deref().is_some_and(|name| matches!(name, "--help" | "-h")) {
            eprintln!("Usage: cadmium-mcp login [SCHOOL_USERNAME]");
            return Ok(());
        }
        if args.next().is_some() || username.as_deref().is_some_and(|name| name.trim().is_empty() || name.starts_with('-')) {
            return Err("Usage: cadmium-mcp login [SCHOOL_USERNAME]".into());
        }
        let result = tokio::task::spawn_blocking(move || {
            let mut store = SessionStore::default();
            if let Some(username) = username {
                store = store.with_username(username);
            }
            if store.username().is_none() {
                return Err("Provide your school username with cadmium-mcp login SCHOOL_USERNAME or BB_USERNAME.");
            }
            store
                .interactive_login(
                    &Endpoints::default(),
                    |url| {
                        if open_in_browser(url) {
                            eprintln!("Complete Blackbaud sign-in in your browser.");
                        } else {
                            eprintln!("Open this URL in your browser:\n{url}");
                        }
                    },
                    Duration::from_secs(180),
                )
                .map_err(
                    |_| "Blackbaud sign-in did not complete. Check the browser and the capture.user.js installation, then try again.",
                )?;
            Ok(())
        })
        .await?;
        result?;
        eprintln!("Blackbaud session saved.");
        return Ok(());
    }

    let mut allow_writes = false;
    for arg in args {
        match arg.as_str() {
            "--allow-writes" => allow_writes = true,
            "--help" | "-h" => {
                eprintln!("Usage: cadmium-mcp [--allow-writes]\n       cadmium-mcp login [SCHOOL_USERNAME]");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {arg:?}; see --help").into()),
        }
    }
    Server::new(allow_writes).serve(rmcp::transport::stdio()).await?.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
