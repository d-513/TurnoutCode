//! Pure, deterministic TUI state machine (`App` + `Effect` + `ActionResult`).
//!
//! All keyboard, mouse, paste, WebSocket, and async HTTP completion handling lives here without
//! touching a real TTY, making every interaction directly unit-testable.

use crate::args::TuiArgs;
use crate::tui::commands::{
    ParsedSlash, SlashCommand, autocomplete_query, command_list, filter_commands, harness_label,
    parse_builtin, pick_effort, pick_harness, pick_permission,
};
use crate::tui::markdown::display_width;
use crate::tui::timeline::{
    PendingAction, TimelineItem, apply_live_chunk, build_timeline, detect_pending_action,
    prune_live_for_event,
};
use crate::tui::ws::WsStatus;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};
use turnout_protocol::api::{
    AnswerQuestion, BlockAction, BlockDetail, BranchGraph, CodeDiff, CommitOutcome,
    CommitSuggestion, CreateBlockRequest, LoginResponse, MoveChat, UpdateBlockRequest,
};
use turnout_protocol::commands::AgentCommand;
use turnout_protocol::events::{LiveItem, ServerEvent};
use turnout_protocol::ids::{BlockId, GrantId, NodeId, ProjectId};
use turnout_protocol::model::{
    ApprovalKind, ApprovalOption, Block, BlockStatus, Effort, HarnessKind, Node, NodeStatus,
    PermissionMode, Project, SessionEvent, StepKind,
};
use turnout_protocol::models::AgentModel;
use turnout_protocol::questions::{Answer, AnswerAction, AnswerValue, FieldInput, QuestionField};
use turnout_protocol::users::User;

/// Side effects emitted by `App` for the async runtime in `mod.rs` to execute.
#[derive(Debug, Clone)]
pub enum Effect {
    Quit,
    Bootstrap,
    ReconnectWs {
        hub_url: String,
        token: Option<String>,
        force: bool,
    },
    LoadProject {
        project_id: ProjectId,
    },
    LoadBlock {
        block_id: BlockId,
    },
    LoadAgentMeta {
        harness: HarnessKind,
        node_id: Option<NodeId>,
        block_id: Option<BlockId>,
    },
    SendPrompt {
        block_id: BlockId,
        text: String,
        step: Option<StepKind>,
    },
    CreateBlock {
        project_id: ProjectId,
        req: Box<CreateBlockRequest>,
    },
    UpdateBlock {
        block_id: BlockId,
        patch: Box<UpdateBlockRequest>,
    },
    BlockAction {
        block_id: BlockId,
        action: BlockAction,
    },
    ClearBlock {
        block_id: BlockId,
    },
    AnswerCredential {
        block_id: BlockId,
        request_id: GrantId,
        allow: bool,
    },
    FamilyContinue {
        block_id: BlockId,
    },
    LoadDiff {
        project_id: ProjectId,
        branch: String,
    },
    SuggestCommit {
        project_id: ProjectId,
        branch: String,
    },
    CommitBranch {
        project_id: ProjectId,
        branch: String,
        message: String,
        push: bool,
    },
    Login {
        hub_url: String,
        username: String,
        password: String,
    },
}

/// Completed async results delivered back into `App`.
#[derive(Debug)]
pub enum ActionResult {
    Bootstrapped {
        user: Option<User>,
        projects: Vec<Project>,
        nodes: Vec<Node>,
    },
    Unauthorized {
        message: String,
    },
    ProjectLoaded {
        project_id: ProjectId,
        graph: Box<BranchGraph>,
        blocks: Vec<Block>,
    },
    BlockLoaded {
        detail: Box<BlockDetail>,
        events: Vec<SessionEvent>,
    },
    AgentCommandsLoaded {
        harness: HarnessKind,
        commands: Vec<AgentCommand>,
    },
    AgentModelsLoaded {
        harness: HarnessKind,
        models: Vec<AgentModel>,
    },
    BlockCreated {
        block: Box<Block>,
    },
    BlockUpdated {
        block: Box<Block>,
    },
    DiffLoaded {
        branch: String,
        diff: Box<CodeDiff>,
    },
    CommitSuggested {
        suggestion: CommitSuggestion,
    },
    Committed {
        outcome: CommitOutcome,
    },
    LoggedIn {
        hub_url: String,
        response: LoginResponse,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub struct ComposerState {
    pub text: String,
    /// Byte offset into `text` (always on a UTF-8 char boundary).
    pub cursor: usize,
    pub step: Option<StepKind>,
    pub history: Vec<String>,
    pub history_idx: Option<usize>,
    pub draft_before_history: String,
    pub slash_selected: usize,
}

impl ComposerState {
    pub fn insert_char(&mut self, c: char) {
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
        self.history_idx = None;
        self.slash_selected = 0;
    }

    pub fn insert_str(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &normalized);
        self.cursor += normalized.len();
        self.history_idx = None;
        self.slash_selected = 0;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.slash_selected = 0;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        let next = self.text[self.cursor..]
            .chars()
            .next()
            .map(|c| self.cursor + c.len_utf8())
            .unwrap_or(self.text.len());
        self.text.drain(self.cursor..next);
        self.slash_selected = 0;
    }

    pub fn delete_word_back(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let before = &self.text[..self.cursor];
        let trimmed_end = before.trim_end_matches(char::is_whitespace).len();
        let start = before[..trimmed_end]
            .rfind(char::is_whitespace)
            .map(|i| i + before[i..].chars().next().map_or(1, char::len_utf8))
            .unwrap_or(0);
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.slash_selected = 0;
    }

    pub fn move_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }

    pub fn move_right(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        if let Some(ch) = self.text[self.cursor..].chars().next() {
            self.cursor += ch.len_utf8();
        }
    }

    pub fn move_line_start(&mut self) {
        let start = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        self.cursor = start;
    }

    pub fn move_line_end(&mut self) {
        let end = self.text[self.cursor..]
            .find('\n')
            .map(|i| self.cursor + i)
            .unwrap_or(self.text.len());
        self.cursor = end;
    }

    pub fn cursor_line_col(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor];
        let line = before.bytes().filter(|&b| b == b'\n').count();
        let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let col = before[line_start..].chars().count();
        (line, col)
    }

    /// `(line_index, display_column_in_terminal_cells)` for hardware cursor placement (handles CJK/emoji).
    pub fn cursor_line_display_col(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor];
        let line = before.bytes().filter(|&b| b == b'\n').count();
        let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let col = display_width(&before[line_start..]);
        (line, col)
    }

    pub fn move_up(&mut self) -> bool {
        let (line, col) = self.cursor_line_col();
        if line == 0 {
            return false;
        }
        let lines: Vec<&str> = self.text.split('\n').collect();
        let mut offset = 0usize;
        for l in &lines[..line - 1] {
            offset += l.len() + 1;
        }
        let target = lines[line - 1];
        let add = target
            .char_indices()
            .nth(col)
            .map(|(i, _)| i)
            .unwrap_or(target.len());
        self.cursor = offset + add;
        true
    }

    pub fn move_down(&mut self) -> bool {
        let (line, col) = self.cursor_line_col();
        let lines: Vec<&str> = self.text.split('\n').collect();
        if line + 1 >= lines.len() {
            return false;
        }
        let mut offset = 0usize;
        for l in &lines[..=line] {
            offset += l.len() + 1;
        }
        let target = lines[line + 1];
        let add = target
            .char_indices()
            .nth(col)
            .map(|(i, _)| i)
            .unwrap_or(target.len());
        self.cursor = offset + add;
        true
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.history_idx = None;
        self.slash_selected = 0;
    }

    pub fn set_text(&mut self, s: String) {
        self.cursor = s.len();
        self.text = s;
        self.slash_selected = 0;
    }

    pub fn push_history(&mut self, entry: &str) {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.history.last().map(String::as_str) != Some(trimmed) {
            self.history.push(trimmed.to_owned());
            if self.history.len() > 200 {
                self.history.remove(0);
            }
        }
        self.history_idx = None;
    }

    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_idx {
            None => {
                self.draft_before_history = self.text.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_idx = Some(next);
        self.set_text(self.history[next].clone());
    }

    pub fn history_next(&mut self) {
        let Some(idx) = self.history_idx else {
            return;
        };
        if idx + 1 >= self.history.len() {
            self.history_idx = None;
            let draft = std::mem::take(&mut self.draft_before_history);
            self.set_text(draft);
        } else {
            let next = idx + 1;
            self.history_idx = Some(next);
            self.set_text(self.history[next].clone());
        }
    }
}

/// Interactive state for an open approval, question, credential request, or paused family.
#[derive(Clone, Debug)]
pub struct InlinePromptState {
    pub action: PendingAction,
    /// Selected option (for approval/credential) or active field index (for question).
    pub selected: usize,
    /// For Question fields: choice option cursor per field.
    pub option_cursor: usize,
    /// For Question fields: values collected so far.
    pub question_values: BTreeMap<String, AnswerValue>,
    /// For Question fields: text/number buffer for the currently focused field.
    pub field_input: String,
    /// Whether keyboard focus is currently on the inline prompt (Tab toggles to composer).
    pub focused: bool,
}

impl InlinePromptState {
    pub fn from_pending(action: PendingAction) -> Self {
        let mut question_values = BTreeMap::new();
        let mut field_input = String::new();
        if let PendingAction::Question { fields, .. } = &action {
            for f in fields {
                match &f.input {
                    FieldInput::Choice {
                        default, multiple, ..
                    } => {
                        if *multiple && !default.is_empty() {
                            question_values
                                .insert(f.id.clone(), AnswerValue::Many(default.clone()));
                        } else if let Some(first) = default.first() {
                            question_values.insert(f.id.clone(), AnswerValue::Text(first.clone()));
                        }
                    }
                    FieldInput::Boolean { default: Some(b) } => {
                        question_values.insert(f.id.clone(), AnswerValue::Bool(*b));
                    }
                    FieldInput::Text {
                        default: Some(t), ..
                    } => {
                        question_values.insert(f.id.clone(), AnswerValue::Text(t.clone()));
                    }
                    FieldInput::Number {
                        default: Some(n), ..
                    } => {
                        question_values.insert(f.id.clone(), AnswerValue::Number(*n));
                    }
                    _ => {}
                }
            }
            if let Some(first) = fields.first() {
                field_input = initial_field_text(first, &question_values);
            }
        }
        Self {
            action,
            selected: 0,
            option_cursor: 0,
            question_values,
            field_input,
            focused: true,
        }
    }

    pub fn key(&self) -> String {
        match &self.action {
            PendingAction::Approval { request_id, .. } => format!("appr:{request_id}"),
            PendingAction::Question { request_id, .. } => format!("q:{request_id}"),
            PendingAction::Credential { request_id, .. } => format!("cred:{request_id}"),
            PendingAction::FamilyPaused => "family".into(),
        }
    }

    /// Flush the active Text/Number field buffer into `question_values` so switching fields or
    /// unfocusing never loses typed input.
    pub fn commit_current_field_input(&mut self) {
        let PendingAction::Question { fields, .. } = &self.action else {
            return;
        };
        let Some(field) = fields.get(self.selected) else {
            return;
        };
        let val = self.field_input.trim().to_owned();
        match field.input {
            FieldInput::Text { .. } => {
                if val.is_empty() {
                    self.question_values.remove(&field.id);
                } else {
                    self.question_values
                        .insert(field.id.clone(), AnswerValue::Text(val));
                }
            }
            FieldInput::Number { .. } => {
                if val.is_empty() {
                    self.question_values.remove(&field.id);
                } else if let Ok(n) = val.parse::<f64>() {
                    self.question_values
                        .insert(field.id.clone(), AnswerValue::Number(n));
                }
            }
            _ => {}
        }
    }
}

fn initial_field_text(field: &QuestionField, vals: &BTreeMap<String, AnswerValue>) -> String {
    match vals.get(&field.id) {
        Some(AnswerValue::Text(s)) => s.clone(),
        Some(AnswerValue::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteFilter {
    All,
    Projects,
    Branches,
    Chats,
}

#[derive(Clone, Debug)]
pub enum PaletteEntry {
    Project {
        id: ProjectId,
        name: String,
        default_branch: String,
    },
    Branch {
        name: String,
        chats: usize,
        dirty: u32,
        needs_you: usize,
    },
    Chat {
        id: BlockId,
        title: String,
        branch: String,
        status: BlockStatus,
    },
    Command {
        label: String,
        detail: String,
        slash: ParsedSlash,
    },
}

impl PaletteEntry {
    pub fn search_text(&self) -> String {
        match self {
            PaletteEntry::Project { name, .. } => format!("project {name}"),
            PaletteEntry::Branch { name, .. } => format!("branch {name}"),
            PaletteEntry::Chat { title, branch, .. } => format!("chat {title} {branch}"),
            PaletteEntry::Command { label, detail, .. } => format!("{label} {detail}"),
        }
    }
}

#[derive(Clone, Debug)]
pub enum PickerKind {
    Agent,
    Model,
    Effort,
    Permission,
    Node,
    BranchMove,
}

#[derive(Clone, Debug)]
pub struct PickerItem {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub active: bool,
}

#[derive(Clone, Debug)]
pub struct NewChatForm {
    pub branch: String,
    pub parent_branch: String,
    pub title: String,
    pub prompt: String,
    pub harness_idx: usize,
    pub perm_idx: usize,
    pub node_idx: usize, // 0 = Auto, 1.. = online runner nodes
    pub focused_field: usize,
}

#[derive(Clone, Debug)]
pub struct CommitDiffState {
    pub branch: String,
    pub loading: bool,
    pub suggesting: bool,
    pub diff: Option<CodeDiff>,
    pub message: String,
    pub push: bool,
    pub scroll: usize,
    pub focus_message: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LoginForm {
    pub hub_url: String,
    pub username: String,
    pub password: String,
    pub focused_field: usize,
    pub submitting: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Modal {
    Palette {
        filter: String,
        kind: PaletteFilter,
        selected: usize,
    },
    NewChat(NewChatForm),
    CommitDiff(CommitDiffState),
    Picker {
        title: String,
        kind: PickerKind,
        filter: String,
        items: Vec<PickerItem>,
        selected: usize,
    },
    Login(LoginForm),
    Help,
}

/// One row in the left sidebar tree.
#[derive(Clone, Debug)]
pub enum SidebarItem {
    NewChat,
    Branch {
        name: String,
        dirty: u32,
        needs_you: usize,
    },
    Chat {
        id: BlockId,
        title: String,
        branch: String,
        status: BlockStatus,
        working: bool,
    },
}

/// Top-level TUI application state.
pub struct App {
    pub hub_url: String,
    pub api_token: Option<String>,
    pub user: Option<User>,
    pub ws_status: WsStatus,
    pub hub_version: Option<String>,
    pub startup: TuiArgs,
    pub startup_applied: bool,

    pub projects: Vec<Project>,
    pub nodes: Vec<Node>,
    pub graph: Option<BranchGraph>,
    pub blocks: Vec<Block>,

    pub active_project_id: Option<ProjectId>,
    pub active_branch: Option<String>,
    pub active_block_id: Option<BlockId>,
    pub block_detail: Option<BlockDetail>,
    pub events: Vec<SessionEvent>,
    pub live: Vec<LiveItem>,

    pub agent_commands: Vec<AgentCommand>,
    pub agent_models: Vec<AgentModel>,
    /// Defaults used when creating a chat directly from the empty composer.
    pub default_harness: HarnessKind,
    pub default_model: Option<String>,
    pub default_effort: Option<Effort>,
    pub default_permission: PermissionMode,
    pub default_node_id: Option<NodeId>,

    pub composer: ComposerState,
    pub inline_prompt: Option<InlinePromptState>,
    pub modal: Option<Modal>,

    pub sidebar_open: bool,
    pub sidebar_focus: bool,
    pub sidebar_selected: usize,

    pub scroll_offset: usize,
    pub max_scroll: usize,
    pub auto_follow: bool,
    pub expand_all_tools: bool,
    pub expanded_tools: HashSet<String>,

    pub notice: Option<(String, bool, Instant)>,
    pub last_ctrl_c: Option<Instant>,
    pub tick: u64,
    pub now_ms: i64,
    pub dirty: bool,
}

impl App {
    pub fn new(hub_url: String, api_token: Option<String>, startup: TuiArgs) -> Self {
        Self {
            hub_url,
            api_token,
            user: None,
            ws_status: WsStatus::Connecting,
            hub_version: None,
            startup,
            startup_applied: false,
            projects: Vec::new(),
            nodes: Vec::new(),
            graph: None,
            blocks: Vec::new(),
            active_project_id: None,
            active_branch: None,
            active_block_id: None,
            block_detail: None,
            events: Vec::new(),
            live: Vec::new(),
            agent_commands: Vec::new(),
            agent_models: Vec::new(),
            default_harness: HarnessKind::ClaudeCode,
            default_model: None,
            default_effort: None,
            default_permission: PermissionMode::Auto,
            default_node_id: None,
            composer: ComposerState::default(),
            inline_prompt: None,
            modal: None,
            sidebar_open: true,
            sidebar_focus: false,
            sidebar_selected: 0,
            scroll_offset: 0,
            max_scroll: 0,
            auto_follow: true,
            expand_all_tools: false,
            expanded_tools: HashSet::new(),
            notice: None,
            last_ctrl_c: None,
            tick: 0,
            now_ms: crate::output::now_ms(),
            dirty: true,
        }
    }

    pub fn set_notice(&mut self, text: impl Into<String>, is_error: bool) {
        self.notice = Some((text.into(), is_error, Instant::now()));
        self.dirty = true;
    }

    pub fn active_project(&self) -> Option<&Project> {
        let id = self.active_project_id?;
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn active_block(&self) -> Option<&Block> {
        if let Some(d) = &self.block_detail
            && Some(d.block.id) == self.active_block_id
        {
            return Some(&d.block);
        }
        let id = self.active_block_id?;
        self.blocks.iter().find(|b| b.id == id)
    }

    pub fn current_harness(&self) -> HarnessKind {
        self.active_block()
            .map(|b| b.harness)
            .unwrap_or(self.default_harness)
    }

    pub fn current_model(&self) -> Option<&str> {
        self.active_block()
            .map(|b| b.model.as_deref())
            .unwrap_or(self.default_model.as_deref())
    }

    pub fn current_effort(&self) -> Option<Effort> {
        self.active_block()
            .map(|b| b.effort)
            .unwrap_or(self.default_effort)
    }

    pub fn current_permission(&self) -> PermissionMode {
        self.active_block()
            .map(|b| b.permission_mode)
            .unwrap_or(self.default_permission)
    }

    pub fn current_branch_name(&self) -> String {
        self.active_block()
            .map(|b| b.branch.clone())
            .or_else(|| self.active_branch.clone())
            .or_else(|| self.active_project().map(|p| p.default_branch.clone()))
            .unwrap_or_else(|| "main".into())
    }

    pub fn current_node_name(&self) -> Option<String> {
        let node_id = self
            .block_detail
            .as_ref()
            .and_then(|d| {
                d.workspace
                    .as_ref()
                    .map(|w| w.node_id)
                    .or_else(|| d.lease.as_ref().and_then(|l| l.holder_node_id))
                    .or(d.block.target_node_id)
            })
            .or(self.default_node_id)?;
        self.nodes
            .iter()
            .find(|n| n.id == node_id)
            .map(|n| n.name.clone())
    }

    pub fn current_dirty_count(&self) -> u32 {
        let branch = self.current_branch_name();
        self.graph
            .as_ref()
            .and_then(|g| g.lanes.iter().find(|l| l.branch == branch))
            .and_then(|l| l.dirty.as_ref())
            .map(|d| d.files)
            .unwrap_or(0)
    }

    pub fn is_working(&self) -> bool {
        self.active_block()
            .is_some_and(|b| b.work.is_some() || b.status == BlockStatus::Running)
    }

    pub fn needs_you_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|b| !b.reviewer && (b.status == BlockStatus::NeedsApproval || b.family_paused))
            .count()
    }

    pub fn online_runner_nodes(&self) -> Vec<&Node> {
        self.nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Online && n.capabilities.runner.is_some())
            .collect()
    }

    pub fn timeline(&self) -> Vec<TimelineItem> {
        build_timeline(&self.events, &self.live, self.current_harness())
    }

    pub fn all_slash_commands(&self) -> Vec<SlashCommand> {
        command_list(&self.agent_commands)
    }

    pub fn slash_completions(&self) -> Option<Vec<SlashCommand>> {
        let q = autocomplete_query(&self.composer.text)?;
        let list = self.all_slash_commands();
        let matches = filter_commands(&list, q);
        (!matches.is_empty()).then_some(matches)
    }

    pub fn sidebar_items(&self) -> Vec<SidebarItem> {
        let mut out = vec![SidebarItem::NewChat];
        let mut seen_branches: Vec<String> = Vec::new();
        if let Some(g) = &self.graph {
            for lane in &g.lanes {
                if lane.archived_at.is_some() {
                    continue;
                }
                if !seen_branches.contains(&lane.branch) {
                    seen_branches.push(lane.branch.clone());
                }
            }
        }
        for b in &self.blocks {
            if !b.reviewer && !seen_branches.contains(&b.branch) {
                seen_branches.push(b.branch.clone());
            }
        }
        if seen_branches.is_empty()
            && let Some(p) = self.active_project()
        {
            seen_branches.push(p.default_branch.clone());
        }

        for branch in seen_branches {
            let dirty = self
                .graph
                .as_ref()
                .and_then(|g| g.lanes.iter().find(|l| l.branch == branch))
                .and_then(|l| l.dirty.as_ref())
                .map(|d| d.files)
                .unwrap_or(0);
            let mut chats: Vec<&Block> = self
                .blocks
                .iter()
                .filter(|b| {
                    b.branch == branch
                        && !b.reviewer
                        && b.started_by.as_ref().is_none_or(|s| s.detached)
                })
                .collect();
            chats.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
            let needs_you = chats
                .iter()
                .filter(|b| b.status == BlockStatus::NeedsApproval || b.family_paused)
                .count();
            out.push(SidebarItem::Branch {
                name: branch.clone(),
                dirty,
                needs_you,
            });
            for c in chats {
                out.push(SidebarItem::Chat {
                    id: c.id,
                    title: c.title.clone(),
                    branch: branch.clone(),
                    status: c.status,
                    working: c.work.is_some(),
                });
            }
        }
        out
    }

    pub fn palette_entries(&self, filter: &str, kind: PaletteFilter) -> Vec<PaletteEntry> {
        let mut items = Vec::new();

        if matches!(kind, PaletteFilter::All | PaletteFilter::Chats) {
            let mut chats: Vec<&Block> = self.blocks.iter().filter(|b| !b.reviewer).collect();
            chats.sort_by_key(|b| {
                let prio = if b.status == BlockStatus::NeedsApproval || b.family_paused {
                    0
                } else if b.work.is_some() {
                    1
                } else {
                    2
                };
                (prio, std::cmp::Reverse(b.updated_at))
            });
            for b in chats {
                items.push(PaletteEntry::Chat {
                    id: b.id,
                    title: b.title.clone(),
                    branch: b.branch.clone(),
                    status: b.status,
                });
            }
        }

        if matches!(kind, PaletteFilter::All | PaletteFilter::Branches)
            && let Some(g) = &self.graph
        {
            for l in g.lanes.iter().filter(|l| l.archived_at.is_none()) {
                let needs = l
                    .blocks
                    .iter()
                    .filter(|b| b.status == BlockStatus::NeedsApproval)
                    .count();
                items.push(PaletteEntry::Branch {
                    name: l.branch.clone(),
                    chats: l.blocks.len(),
                    dirty: l.dirty.as_ref().map_or(0, |d| d.files),
                    needs_you: needs,
                });
            }
        }

        if matches!(kind, PaletteFilter::All | PaletteFilter::Projects) {
            for p in &self.projects {
                items.push(PaletteEntry::Project {
                    id: p.id,
                    name: p.name.clone(),
                    default_branch: p.default_branch.clone(),
                });
            }
        }

        if kind == PaletteFilter::All {
            for (label, detail, slash) in [
                (
                    "New chat",
                    "Create a new chat on any branch",
                    ParsedSlash::NewChat { branch: None },
                ),
                (
                    "Commit / Diff",
                    "Inspect uncommitted changes and commit",
                    ParsedSlash::Commit,
                ),
                (
                    "Switch agent",
                    "Choose harness (Claude Code, Codex, …)",
                    ParsedSlash::Agent { arg: String::new() },
                ),
                (
                    "Switch model",
                    "Pick explicit model or reset to default",
                    ParsedSlash::Model { arg: String::new() },
                ),
                (
                    "Set effort",
                    "Choose reasoning effort level",
                    ParsedSlash::Effort { arg: String::new() },
                ),
                (
                    "Switch node",
                    "Pick target node for this chat",
                    ParsedSlash::Node { arg: String::new() },
                ),
                (
                    "Toggle sidebar",
                    "Show or hide branch/chat tree",
                    ParsedSlash::ToggleSidebar,
                ),
                (
                    "Expand/collapse tools",
                    "Toggle all tool call details",
                    ParsedSlash::ToggleTools,
                ),
                (
                    "Help & keybindings",
                    "Show shortcuts and slash commands",
                    ParsedSlash::Help,
                ),
            ] {
                items.push(PaletteEntry::Command {
                    label: label.into(),
                    detail: detail.into(),
                    slash,
                });
            }
        }

        let q = filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return items;
        }
        items
            .into_iter()
            .filter(|e| fuzzy_match(&e.search_text().to_ascii_lowercase(), &q))
            .collect()
    }

    pub fn sync_inline_prompt(&mut self) {
        let family_paused = self.active_block().is_some_and(|b| b.family_paused);
        let items = self.timeline();
        let pending = detect_pending_action(&items, family_paused);
        match pending {
            None => {
                self.inline_prompt = None;
            }
            Some(act) => {
                let next_state = InlinePromptState::from_pending(act);
                let same = self
                    .inline_prompt
                    .as_ref()
                    .is_some_and(|cur| cur.key() == next_state.key());
                if !same {
                    let mut st = next_state;
                    st.focused = self.composer.text.is_empty();
                    self.inline_prompt = Some(st);
                }
            }
        }
    }

    pub fn on_tick(&mut self, now_ms: i64) {
        self.tick = self.tick.wrapping_add(1);
        self.now_ms = now_ms;
        if let Some((_, _, at)) = &self.notice
            && at.elapsed() > Duration::from_secs(6)
        {
            self.notice = None;
            self.dirty = true;
        }
        if let Some(at) = self.last_ctrl_c
            && at.elapsed() > Duration::from_secs(2)
        {
            self.last_ctrl_c = None;
        }
        if self.is_working() {
            self.dirty = true;
        }
    }

    pub fn apply_ws_status(&mut self, status: WsStatus) -> Vec<Effect> {
        let prev = self.ws_status.clone();
        self.ws_status = status.clone();
        self.dirty = true;
        let mut effects = Vec::new();
        match status {
            // Re-sync after a reconnect so no events were missed.
            WsStatus::Connected if !matches!(prev, WsStatus::Connecting) => {
                effects.push(Effect::Bootstrap);
                if let Some(pid) = self.active_project_id {
                    effects.push(Effect::LoadProject { project_id: pid });
                }
                if let Some(bid) = self.active_block_id {
                    effects.push(Effect::LoadBlock { block_id: bid });
                }
            }
            WsStatus::Unauthorized => {
                self.open_login_modal(Some("Authentication required — sign in to the Hub".into()));
            }
            _ => {}
        }
        effects
    }

    pub fn apply_server_event(&mut self, ev: ServerEvent) -> Vec<Effect> {
        self.dirty = true;
        let mut effects = Vec::new();
        match ev {
            ServerEvent::Hello { hub_version } => {
                self.hub_version = Some(hub_version);
            }
            ServerEvent::BlockUpserted { block } => {
                let is_active = Some(block.id) == self.active_block_id;
                let prev_harness = self.active_block().map(|b| b.harness);
                if Some(block.project_id) == self.active_project_id {
                    if let Some(existing) = self.blocks.iter_mut().find(|b| b.id == block.id) {
                        *existing = block.clone();
                    } else {
                        self.blocks.insert(0, block.clone());
                    }
                }
                if is_active {
                    if let Some(d) = &mut self.block_detail {
                        d.block = block.clone();
                    }
                    self.active_branch = Some(block.branch.clone());
                    if block.work.is_none() {
                        // Turn ended; clear leftover live thought/text items.
                        self.live.retain(|l| l.subagent.is_some());
                    }
                    if prev_harness != Some(block.harness) {
                        effects.push(Effect::LoadAgentMeta {
                            harness: block.harness,
                            node_id: block.target_node_id,
                            block_id: Some(block.id),
                        });
                    }
                    self.sync_inline_prompt();
                }
            }
            ServerEvent::BlockDeleted { block_id } => {
                self.blocks.retain(|b| b.id != block_id);
                if self.active_block_id == Some(block_id) {
                    self.active_block_id = None;
                    self.block_detail = None;
                    self.events.clear();
                    self.live.clear();
                    self.inline_prompt = None;
                }
            }
            ServerEvent::SessionEventAppended { event }
                if Some(event.block_id) == self.active_block_id =>
            {
                prune_live_for_event(&mut self.live, &event);
                if let Some(existing) = self.events.iter_mut().find(|e| e.id == event.id) {
                    *existing = event;
                } else {
                    self.events.push(event);
                }
                self.sync_inline_prompt();
            }
            ServerEvent::SessionRewound { block_id, removed }
                if Some(block_id) == self.active_block_id =>
            {
                let rem: HashSet<_> = removed.into_iter().collect();
                self.events.retain(|e| !rem.contains(&e.id));
                self.sync_inline_prompt();
            }
            ServerEvent::Live { chunk } if Some(chunk.block_id) == self.active_block_id => {
                apply_live_chunk(&mut self.live, &chunk);
            }
            ServerEvent::PortsChanged { block_id, ports } => {
                if Some(block_id) == self.active_block_id
                    && let Some(d) = &mut self.block_detail
                {
                    d.ports = ports;
                }
            }
            ServerEvent::NodeUpserted { node } => {
                if let Some(existing) = self.nodes.iter_mut().find(|n| n.id == node.id) {
                    *existing = node;
                } else {
                    self.nodes.push(node);
                }
            }
            ServerEvent::NodeRemoved { node_id } => {
                self.nodes.retain(|n| n.id != node_id);
            }
            ServerEvent::BranchesChanged { project_id }
                if Some(project_id) == self.active_project_id =>
            {
                effects.push(Effect::LoadProject { project_id });
            }
            ServerEvent::AgentCommandsChanged { harness, node_id }
                if harness == self.current_harness() =>
            {
                effects.push(Effect::LoadAgentMeta {
                    harness,
                    node_id: Some(node_id),
                    block_id: self.active_block_id,
                });
            }
            ServerEvent::Notice { level, message } => {
                let is_err = matches!(level, turnout_protocol::events::NoticeLevel::Error);
                self.set_notice(message, is_err);
            }
            _ => {}
        }
        effects
    }

    pub fn apply_action_result(&mut self, res: ActionResult) -> Vec<Effect> {
        self.dirty = true;
        let mut effects = Vec::new();
        match res {
            ActionResult::Bootstrapped {
                user,
                projects,
                nodes,
            } => {
                self.user = user;
                self.projects = projects;
                self.nodes = nodes;
                if matches!(self.modal, Some(Modal::Login(_))) {
                    self.modal = None;
                }
                if !self.startup_applied {
                    self.startup_applied = true;
                    // Handle explicit `--chat <id>` first.
                    if let Some(chat_id) = self.startup.chat {
                        self.active_block_id = Some(chat_id);
                        effects.push(Effect::LoadBlock { block_id: chat_id });
                    }
                    // Resolve project by `--project <name-or-id>`, else first project.
                    let chosen_proj = self
                        .startup
                        .project
                        .as_deref()
                        .and_then(|q| {
                            self.projects.iter().find(|p| {
                                p.id.to_string().eq_ignore_ascii_case(q)
                                    || p.name.eq_ignore_ascii_case(q)
                            })
                        })
                        .or_else(|| self.projects.first())
                        .map(|p| (p.id, p.default_branch.clone()));

                    if let Some((pid, def_branch)) = chosen_proj {
                        self.active_project_id = Some(pid);
                        self.active_branch = self.startup.branch.clone().or(Some(def_branch));
                        effects.push(Effect::LoadProject { project_id: pid });
                    }
                } else if self.active_project_id.is_none()
                    && let Some(first) = self.projects.first()
                {
                    let pid = first.id;
                    self.active_project_id = Some(pid);
                    self.active_branch = Some(first.default_branch.clone());
                    effects.push(Effect::LoadProject { project_id: pid });
                }
                effects.push(Effect::LoadAgentMeta {
                    harness: self.current_harness(),
                    node_id: self.default_node_id,
                    block_id: self.active_block_id,
                });
            }
            ActionResult::Unauthorized { message } => {
                self.ws_status = WsStatus::Unauthorized;
                self.open_login_modal(Some(message));
            }
            ActionResult::ProjectLoaded {
                project_id,
                graph,
                blocks,
            } => {
                if Some(project_id) != self.active_project_id {
                    return effects;
                }
                self.graph = Some(*graph);
                self.blocks = blocks;

                // Auto-select the latest chat on the active branch (or latest chat in project)
                // when no chat is currently open.
                if self.active_block_id.is_none() {
                    let target_branch = self.active_branch.as_deref();
                    let best = self
                        .blocks
                        .iter()
                        .filter(|b| !b.reviewer)
                        .filter(|b| target_branch.is_none_or(|br| b.branch == br))
                        .max_by_key(|b| b.updated_at)
                        .or_else(|| {
                            self.blocks
                                .iter()
                                .filter(|b| !b.reviewer)
                                .max_by_key(|b| b.updated_at)
                        });
                    if let Some(b) = best {
                        let bid = b.id;
                        self.active_block_id = Some(bid);
                        self.active_branch = Some(b.branch.clone());
                        effects.push(Effect::LoadBlock { block_id: bid });
                    }
                }
            }
            ActionResult::BlockLoaded { detail, events } => {
                if Some(detail.block.id) != self.active_block_id && self.active_block_id.is_some() {
                    return effects;
                }
                let bid = detail.block.id;
                let pid = detail.block.project_id;
                let harness = detail.block.harness;
                let node_id = detail.block.target_node_id;
                self.active_block_id = Some(bid);
                self.active_branch = Some(detail.block.branch.clone());
                if self.active_project_id != Some(pid) {
                    self.active_project_id = Some(pid);
                    effects.push(Effect::LoadProject { project_id: pid });
                }
                self.live = detail.live.clone();
                self.block_detail = Some(*detail);
                self.events = events;
                self.auto_follow = true;
                self.sync_inline_prompt();
                effects.push(Effect::LoadAgentMeta {
                    harness,
                    node_id,
                    block_id: Some(bid),
                });
            }
            ActionResult::AgentCommandsLoaded { harness, commands } => {
                if harness == self.current_harness() {
                    self.agent_commands = commands;
                }
            }
            ActionResult::AgentModelsLoaded { harness, models } => {
                if harness == self.current_harness() {
                    self.agent_models = models
                        .into_iter()
                        .filter(|m| !m.id.eq_ignore_ascii_case("default"))
                        .collect();
                    if self.default_model.is_none()
                        && let Some(first) = self.agent_models.first()
                    {
                        self.default_model = Some(first.id.clone());
                    }
                }
            }
            ActionResult::BlockCreated { block } => {
                let bid = block.id;
                let pid = block.project_id;
                self.active_project_id = Some(pid);
                self.active_branch = Some(block.branch.clone());
                self.active_block_id = Some(bid);
                self.events.clear();
                self.live.clear();
                self.block_detail = None;
                self.inline_prompt = None;
                self.auto_follow = true;
                if !self.blocks.iter().any(|b| b.id == bid) {
                    self.blocks.insert(0, *block);
                }
                effects.push(Effect::LoadBlock { block_id: bid });
                effects.push(Effect::LoadProject { project_id: pid });
            }
            ActionResult::BlockUpdated { block } => {
                let bid = block.id;
                if let Some(existing) = self.blocks.iter_mut().find(|b| b.id == bid) {
                    *existing = (*block).clone();
                }
                if Some(bid) == self.active_block_id {
                    if let Some(d) = &mut self.block_detail {
                        d.block = (*block).clone();
                    }
                    self.active_branch = Some(block.branch.clone());
                    self.sync_inline_prompt();
                }
            }
            ActionResult::DiffLoaded { branch, diff } => {
                if let Some(Modal::CommitDiff(st)) = &mut self.modal
                    && st.branch == branch
                {
                    st.loading = false;
                    st.diff = Some(*diff);
                }
            }
            ActionResult::CommitSuggested { suggestion } => {
                if let Some(Modal::CommitDiff(st)) = &mut self.modal {
                    st.suggesting = false;
                    st.message = suggestion.message;
                    st.focus_message = true;
                }
            }
            ActionResult::Committed { outcome } => {
                self.modal = None;
                match outcome {
                    CommitOutcome::Committed { commit, push_error } => {
                        let sha = &commit.sha[..commit.sha.len().min(7)];
                        if let Some(err) = push_error {
                            self.set_notice(format!("Committed {sha}, push failed: {err}"), true);
                        } else {
                            self.set_notice(format!("Committed {sha}: {}", commit.subject), false);
                        }
                    }
                    CommitOutcome::Queued { pending } => {
                        self.set_notice(
                            format!("Commit queued for end of turn: {}", pending.message),
                            false,
                        );
                    }
                }
                if let Some(pid) = self.active_project_id {
                    effects.push(Effect::LoadProject { project_id: pid });
                }
            }
            ActionResult::LoggedIn { hub_url, response } => {
                self.hub_url = hub_url.clone();
                self.api_token = Some(response.token.clone());
                self.user = Some(response.user);
                self.modal = None;
                self.set_notice("Signed in to Hub", false);
                effects.push(Effect::ReconnectWs {
                    hub_url,
                    token: self.api_token.clone(),
                    force: true,
                });
                effects.push(Effect::Bootstrap);
            }
            ActionResult::Notice { text, is_error } => {
                if let Some(Modal::Login(form)) = &mut self.modal
                    && is_error
                {
                    form.submitting = false;
                    form.error = Some(text);
                    return effects;
                }
                if let Some(Modal::CommitDiff(st)) = &mut self.modal
                    && is_error
                {
                    st.loading = false;
                    st.suggesting = false;
                    st.error = Some(text);
                    return effects;
                }
                self.set_notice(text, is_error);
            }
        }
        effects
    }

    pub fn open_login_modal(&mut self, error: Option<String>) {
        self.modal = Some(Modal::Login(LoginForm {
            hub_url: self.hub_url.clone(),
            username: self
                .user
                .as_ref()
                .map(|u| u.username.clone())
                .unwrap_or_else(|| "admin".into()),
            password: String::new(),
            focused_field: 2,
            submitting: false,
            error,
        }));
    }

    pub fn open_palette(&mut self, kind: PaletteFilter) {
        self.modal = Some(Modal::Palette {
            filter: String::new(),
            kind,
            selected: 0,
        });
    }

    pub fn open_new_chat(&mut self, branch: Option<String>) {
        let def_branch = self
            .active_project()
            .map(|p| p.default_branch.clone())
            .unwrap_or_else(|| "main".into());
        let branch_val = branch.unwrap_or_else(|| self.current_branch_name());
        let harness_idx = HarnessKind::ALL
            .iter()
            .position(|&h| h == self.current_harness())
            .unwrap_or(0);
        let perm_idx = PermissionMode::ALL
            .iter()
            .position(|&p| p == self.current_permission())
            .unwrap_or(0);
        self.modal = Some(Modal::NewChat(NewChatForm {
            branch: branch_val,
            parent_branch: def_branch,
            title: String::new(),
            prompt: String::new(),
            harness_idx,
            perm_idx,
            node_idx: 0,
            focused_field: 0,
        }));
    }

    pub fn open_commit_diff(&mut self) -> Vec<Effect> {
        let Some(pid) = self.active_project_id else {
            self.set_notice("No active project", true);
            return vec![];
        };
        let branch = self.current_branch_name();
        self.modal = Some(Modal::CommitDiff(CommitDiffState {
            branch: branch.clone(),
            loading: true,
            suggesting: false,
            diff: None,
            message: String::new(),
            push: false,
            scroll: 0,
            focus_message: false,
            error: None,
        }));
        vec![Effect::LoadDiff {
            project_id: pid,
            branch,
        }]
    }

    pub fn open_picker(&mut self, kind: PickerKind) {
        let (title, items) = match kind {
            PickerKind::Agent => {
                let cur = self.current_harness();
                let list = HarnessKind::ALL
                    .iter()
                    .map(|&h| PickerItem {
                        id: h.as_str().into(),
                        label: harness_label(h).into(),
                        detail: h.as_str().into(),
                        active: h == cur,
                    })
                    .collect();
                ("Switch Agent".into(), list)
            }
            PickerKind::Model => {
                let cur = self.current_model().map(str::to_owned);
                let list = self
                    .agent_models
                    .iter()
                    .map(|m| PickerItem {
                        id: m.id.clone(),
                        label: m.name.clone(),
                        detail: m.description.clone().unwrap_or_else(|| m.id.clone()),
                        active: cur.as_deref() == Some(m.id.as_str()),
                    })
                    .collect();
                ("Choose Model".into(), list)
            }
            PickerKind::Effort => {
                let cur = self.current_effort();
                let mut list = vec![PickerItem {
                    id: "__default__".into(),
                    label: "Default".into(),
                    detail: "Agent default effort".into(),
                    active: cur.is_none(),
                }];
                for &e in Effort::ALL {
                    list.push(PickerItem {
                        id: e.as_str().into(),
                        label: e.as_str().into(),
                        detail: String::new(),
                        active: cur == Some(e),
                    });
                }
                ("Reasoning Effort".into(), list)
            }
            PickerKind::Permission => {
                let cur = self.current_permission();
                let list = PermissionMode::ALL
                    .iter()
                    .map(|&p| {
                        let detail = match p {
                            PermissionMode::Auto => "Safe tools auto-approved; risky ones ask",
                            PermissionMode::Ask => "Ask before every tool call",
                            PermissionMode::Bypass => "Full access without prompts",
                        };
                        PickerItem {
                            id: p.as_str().into(),
                            label: p.as_str().into(),
                            detail: detail.into(),
                            active: p == cur,
                        }
                    })
                    .collect();
                ("Permission Mode".into(), list)
            }
            PickerKind::Node => {
                let cur = self
                    .active_block()
                    .and_then(|b| b.target_node_id)
                    .or(self.default_node_id);
                let mut list = Vec::new();
                // Hub's `PATCH /blocks/{id}` treats `target_node_id: None` as "unchanged",
                // so "Auto" is only meaningful as the default when no chat is active.
                if self.active_block_id.is_none() {
                    list.push(PickerItem {
                        id: "__auto__".into(),
                        label: "Auto (scheduler picks)".into(),
                        detail: "Default for new chats".into(),
                        active: cur.is_none(),
                    });
                }
                for n in &self.nodes {
                    if n.capabilities.runner.is_some() {
                        list.push(PickerItem {
                            id: n.id.to_string(),
                            label: n.name.clone(),
                            detail: format!("{} · {}", n.status, n.isolation_tier),
                            active: cur == Some(n.id),
                        });
                    }
                }
                ("Target Node".into(), list)
            }
            PickerKind::BranchMove => {
                let cur = self.current_branch_name();
                let mut branches: Vec<String> = self
                    .graph
                    .as_ref()
                    .map(|g| {
                        g.lanes
                            .iter()
                            .filter(|l| l.archived_at.is_none())
                            .map(|l| l.branch.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                if branches.is_empty() {
                    branches.push(cur.clone());
                }
                let list = branches
                    .into_iter()
                    .map(|br| PickerItem {
                        id: br.clone(),
                        label: br.clone(),
                        detail: if br == cur {
                            "current".into()
                        } else {
                            String::new()
                        },
                        active: br == cur,
                    })
                    .collect();
                ("Switch / Move Branch".into(), list)
            }
        };
        let selected = items.iter().position(|i| i.active).unwrap_or(0);
        self.modal = Some(Modal::Picker {
            title,
            kind,
            filter: String::new(),
            items,
            selected,
        });
    }

    pub fn handle_paste(&mut self, text: &str) {
        self.dirty = true;
        if let Some(modal) = &mut self.modal {
            match modal {
                Modal::Palette {
                    filter, selected, ..
                } => {
                    filter.push_str(text.trim());
                    *selected = 0;
                }
                Modal::CommitDiff(st) if st.focus_message => {
                    st.message.push_str(text);
                }
                Modal::NewChat(f) => match f.focused_field {
                    0 => f.branch.push_str(text.trim()),
                    1 => f.parent_branch.push_str(text.trim()),
                    5 => f.title.push_str(text.trim()),
                    6 => f.prompt.push_str(text),
                    _ => {}
                },
                Modal::Login(f) => match f.focused_field {
                    0 => f.hub_url.push_str(text.trim()),
                    1 => f.username.push_str(text.trim()),
                    2 => f.password.push_str(text.trim()),
                    _ => {}
                },
                _ => {}
            }
            return;
        }
        self.composer.insert_str(text);
    }

    pub fn handle_mouse(&mut self, ev: MouseEvent) {
        if self.modal.is_some() {
            if let Some(Modal::CommitDiff(st)) = &mut self.modal {
                match ev.kind {
                    MouseEventKind::ScrollUp => {
                        st.scroll = st.scroll.saturating_sub(3);
                        self.dirty = true;
                    }
                    MouseEventKind::ScrollDown => {
                        st.scroll = st.scroll.saturating_add(3);
                        self.dirty = true;
                    }
                    _ => {}
                }
            }
            return;
        }
        match ev.kind {
            MouseEventKind::ScrollUp => {
                self.scroll_up(3);
            }
            MouseEventKind::ScrollDown => {
                self.scroll_down(3);
            }
            _ => {}
        }
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.auto_follow = false;
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
        self.dirty = true;
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_offset = (self.scroll_offset + lines).min(self.max_scroll);
        if self.scroll_offset >= self.max_scroll {
            self.auto_follow = true;
        }
        self.dirty = true;
    }

    pub fn jump_to_bottom(&mut self) {
        self.auto_follow = true;
        self.scroll_offset = self.max_scroll;
        self.dirty = true;
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.dirty = true;

        // Global Ctrl+C: smart layered cancel / stop / double-tap quit (like Claude Code).
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return self.handle_ctrl_c();
        }

        // Global Ctrl+Q: immediate clean exit.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('q') {
            return vec![Effect::Quit];
        }

        // If a modal is open, route keys exclusively to it.
        if self.modal.is_some() {
            return self.handle_modal_key(key);
        }

        // Global shortcuts (when no modal is open).
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('k') | KeyCode::Char('p') => {
                    self.open_palette(PaletteFilter::All);
                    return vec![];
                }
                KeyCode::Char('n') => {
                    self.open_new_chat(None);
                    return vec![];
                }
                KeyCode::Char('b') => {
                    self.sidebar_open = !self.sidebar_open;
                    if !self.sidebar_open {
                        self.sidebar_focus = false;
                    }
                    return vec![];
                }
                KeyCode::Char('o') => {
                    self.expand_all_tools = !self.expand_all_tools;
                    if !self.expand_all_tools {
                        self.expanded_tools.clear();
                    }
                    self.set_notice(
                        if self.expand_all_tools {
                            "Expanded all tool calls"
                        } else {
                            "Collapsed all tool calls"
                        },
                        false,
                    );
                    return vec![];
                }
                KeyCode::Char('g') => {
                    return self.open_commit_diff();
                }
                KeyCode::Char('h') => {
                    self.sidebar_open = true;
                    self.sidebar_focus = true;
                    return vec![];
                }
                KeyCode::Char('l') => {
                    self.sidebar_focus = false;
                    return vec![];
                }
                KeyCode::Char('j') => {
                    // Ctrl+J inserts newline in composer (classic terminal shortcut).
                    self.sidebar_focus = false;
                    self.composer.insert_char('\n');
                    return vec![];
                }
                KeyCode::Char('a') => {
                    self.composer.move_line_start();
                    return vec![];
                }
                KeyCode::Char('e') => {
                    self.composer.move_line_end();
                    return vec![];
                }
                KeyCode::Char('w') => {
                    self.composer.delete_word_back();
                    return vec![];
                }
                KeyCode::Char('u') => {
                    self.composer.clear();
                    return vec![];
                }
                KeyCode::Char('d') => {
                    self.scroll_down(12);
                    return vec![];
                }
                KeyCode::Char('r') => {
                    return vec![Effect::ReconnectWs {
                        hub_url: self.hub_url.clone(),
                        token: self.api_token.clone(),
                        force: true,
                    }];
                }
                _ => {}
            }
        }

        // Conversation paging keys work from anywhere.
        match key.code {
            KeyCode::PageUp => {
                self.scroll_up(14);
                return vec![];
            }
            KeyCode::PageDown => {
                self.scroll_down(14);
                return vec![];
            }
            KeyCode::F(1) => {
                self.modal = Some(Modal::Help);
                return vec![];
            }
            _ => {}
        }

        // Sidebar focus routing.
        if self.sidebar_focus {
            return self.handle_sidebar_key(key);
        }

        // Inline action prompt routing (when focused).
        if self.inline_prompt.as_ref().is_some_and(|p| p.focused) {
            if key.code == KeyCode::Tab {
                if let Some(p) = &mut self.inline_prompt {
                    p.commit_current_field_input();
                    // For multi-field questions, Tab cycles fields before leaving to composer.
                    if let PendingAction::Question { fields, .. } = &p.action
                        && p.selected + 1 < fields.len()
                    {
                        p.selected += 1;
                        p.option_cursor = 0;
                        p.field_input = initial_field_text(&fields[p.selected], &p.question_values);
                        return vec![];
                    }
                    p.focused = false;
                }
                return vec![];
            }
            return self.handle_inline_prompt_key(key);
        }

        // Tab when inline prompt exists (but unfocused) focuses the inline prompt.
        if key.code == KeyCode::Tab
            && self.slash_completions().is_none()
            && self.inline_prompt.is_some()
        {
            if let Some(p) = &mut self.inline_prompt {
                p.focused = true;
            }
            return vec![];
        }

        // Slash autocomplete popup handling.
        if let Some(matches) = self.slash_completions() {
            match key.code {
                KeyCode::Up => {
                    if self.composer.slash_selected == 0 {
                        self.composer.slash_selected = matches.len().saturating_sub(1);
                    } else {
                        self.composer.slash_selected -= 1;
                    }
                    return vec![];
                }
                KeyCode::Down => {
                    self.composer.slash_selected =
                        (self.composer.slash_selected + 1) % matches.len().max(1);
                    return vec![];
                }
                KeyCode::Tab => {
                    if let Some(chosen) = matches.get(self.composer.slash_selected) {
                        self.composer.set_text(format!("/{} ", chosen.name));
                    }
                    return vec![];
                }
                KeyCode::Esc => {
                    self.composer.clear();
                    return vec![];
                }
                KeyCode::Enter
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                {
                    if let Some(chosen) = matches.get(self.composer.slash_selected) {
                        // If it's a zero-arg builtin (no hint), execute directly; otherwise fill `/name `
                        // unless the user already typed the exact command name!
                        let exact = self.composer.text.trim() == format!("/{}", chosen.name);
                        if chosen.hint.is_none() || exact {
                            let cmd_text = format!("/{}", chosen.name);
                            self.composer.clear();
                            return self.submit_text(cmd_text);
                        } else {
                            self.composer.set_text(format!("/{} ", chosen.name));
                            return vec![];
                        }
                    }
                }
                _ => {}
            }
        }

        // Composer keybindings.
        match key.code {
            KeyCode::Esc => {
                if !self.composer.text.is_empty() {
                    self.composer.clear();
                } else if self.composer.step.is_some() {
                    self.composer.step = None;
                } else if self.is_working()
                    && let Some(bid) = self.active_block_id
                {
                    self.set_notice("Stopping agent…", false);
                    return vec![Effect::BlockAction {
                        block_id: bid,
                        action: BlockAction::Cancel,
                    }];
                } else if !self.auto_follow {
                    self.jump_to_bottom();
                }
            }
            KeyCode::Enter => {
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT)
                {
                    self.composer.insert_char('\n');
                } else {
                    let text = std::mem::take(&mut self.composer.text);
                    self.composer.cursor = 0;
                    self.composer.history_idx = None;
                    return self.submit_text(text);
                }
            }
            KeyCode::Backspace => self.composer.backspace(),
            KeyCode::Delete => self.composer.delete(),
            KeyCode::Left => self.composer.move_left(),
            KeyCode::Right => self.composer.move_right(),
            KeyCode::Home => self.composer.move_line_start(),
            KeyCode::End => self.composer.move_line_end(),
            KeyCode::Up if !self.composer.move_up() => {
                self.composer.history_prev();
            }
            KeyCode::Down if !self.composer.move_down() => {
                self.composer.history_next();
            }
            KeyCode::Char('G') if self.composer.text.is_empty() && !self.auto_follow => {
                self.jump_to_bottom();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.composer.insert_char(c);
            }
            _ => {}
        }
        vec![]
    }

    fn handle_ctrl_c(&mut self) -> Vec<Effect> {
        if self.modal.is_some() {
            self.modal = None;
            return vec![];
        }
        if !self.composer.text.is_empty() {
            self.composer.clear();
            self.set_notice("Cleared input", false);
            return vec![];
        }
        if self.is_working()
            && self.last_ctrl_c.is_none()
            && let Some(bid) = self.active_block_id
        {
            self.last_ctrl_c = Some(Instant::now());
            self.set_notice("Stopping agent… press Ctrl+C again to exit", false);
            return vec![Effect::BlockAction {
                block_id: bid,
                action: BlockAction::Cancel,
            }];
        }
        if let Some(prev) = self.last_ctrl_c
            && prev.elapsed() <= Duration::from_secs(2)
        {
            return vec![Effect::Quit];
        }
        self.last_ctrl_c = Some(Instant::now());
        self.set_notice("Press Ctrl+C again to exit", false);
        vec![]
    }

    fn handle_sidebar_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let items = self.sidebar_items();
        let len = items.len().max(1);
        match key.code {
            KeyCode::Esc | KeyCode::Right | KeyCode::Tab => {
                self.sidebar_focus = false;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.sidebar_selected = self.sidebar_selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.sidebar_selected = (self.sidebar_selected + 1).min(len - 1);
            }
            KeyCode::Enter => {
                self.sidebar_focus = false;
                if let Some(item) = items.get(self.sidebar_selected) {
                    match item {
                        SidebarItem::NewChat => {
                            self.open_new_chat(None);
                        }
                        SidebarItem::Branch { name, .. } => {
                            self.active_branch = Some(name.clone());
                            let latest = self
                                .blocks
                                .iter()
                                .filter(|b| b.branch == *name && !b.reviewer)
                                .max_by_key(|b| b.updated_at)
                                .map(|b| b.id);
                            if let Some(bid) = latest {
                                self.active_block_id = Some(bid);
                                return vec![Effect::LoadBlock { block_id: bid }];
                            } else {
                                self.active_block_id = None;
                                self.block_detail = None;
                                self.events.clear();
                                self.live.clear();
                                self.inline_prompt = None;
                            }
                        }
                        SidebarItem::Chat { id, branch, .. } => {
                            self.active_branch = Some(branch.clone());
                            self.active_block_id = Some(*id);
                            return vec![Effect::LoadBlock { block_id: *id }];
                        }
                    }
                }
            }
            _ => {}
        }
        vec![]
    }

    fn handle_inline_prompt_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(bid) = self.active_block_id else {
            return vec![];
        };
        let Some(prompt) = &mut self.inline_prompt else {
            return vec![];
        };

        match &prompt.action {
            PendingAction::Approval {
                request_id,
                options,
                ..
            } => {
                let req_id = request_id.clone();
                let opt_len = options.len();
                // Options + trailing "Reject" if no reject option exists.
                let total = opt_len.max(1) + if opt_len == 0 { 1 } else { 0 };
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        prompt.selected = prompt.selected.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        prompt.selected = (prompt.selected + 1).min(total.saturating_sub(1));
                    }
                    KeyCode::Esc => {
                        prompt.focused = false;
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') => {
                        self.inline_prompt = None;
                        return vec![Effect::BlockAction {
                            block_id: bid,
                            action: BlockAction::Reject {
                                request_id: Some(req_id),
                            },
                        }];
                    }
                    KeyCode::Char('y') | KeyCode::Char('Y') => {
                        let choice = preferred_allow_option(options);
                        self.inline_prompt = None;
                        return vec![Effect::BlockAction {
                            block_id: bid,
                            action: BlockAction::Approve {
                                request_id: Some(req_id),
                                choice,
                            },
                        }];
                    }
                    KeyCode::Char(d @ '1'..='9') => {
                        let idx = (d as u8 - b'1') as usize;
                        if let Some(opt) = options.get(idx) {
                            let choice = Some(opt.id.clone());
                            self.inline_prompt = None;
                            return vec![Effect::BlockAction {
                                block_id: bid,
                                action: BlockAction::Approve {
                                    request_id: Some(req_id),
                                    choice,
                                },
                            }];
                        }
                    }
                    KeyCode::Enter => {
                        let action = if let Some(opt) = options.get(prompt.selected) {
                            BlockAction::Approve {
                                request_id: Some(req_id),
                                choice: Some(opt.id.clone()),
                            }
                        } else if prompt.selected == 0 {
                            BlockAction::Approve {
                                request_id: Some(req_id),
                                choice: None,
                            }
                        } else {
                            BlockAction::Reject {
                                request_id: Some(req_id),
                            }
                        };
                        self.inline_prompt = None;
                        return vec![Effect::BlockAction {
                            block_id: bid,
                            action,
                        }];
                    }
                    _ => {}
                }
            }
            PendingAction::Credential { request_id, .. } => {
                let req_id = *request_id;
                match key.code {
                    KeyCode::Left | KeyCode::Up | KeyCode::Char('h') | KeyCode::Char('k') => {
                        prompt.selected = 0;
                    }
                    KeyCode::Right | KeyCode::Down | KeyCode::Char('l') | KeyCode::Char('j') => {
                        prompt.selected = 1;
                    }
                    KeyCode::Char('y') | KeyCode::Char('Y') => {
                        self.inline_prompt = None;
                        return vec![Effect::AnswerCredential {
                            block_id: bid,
                            request_id: req_id,
                            allow: true,
                        }];
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') => {
                        self.inline_prompt = None;
                        return vec![Effect::AnswerCredential {
                            block_id: bid,
                            request_id: req_id,
                            allow: false,
                        }];
                    }
                    KeyCode::Enter => {
                        let allow = prompt.selected == 0;
                        self.inline_prompt = None;
                        return vec![Effect::AnswerCredential {
                            block_id: bid,
                            request_id: req_id,
                            allow,
                        }];
                    }
                    KeyCode::Esc => prompt.focused = false,
                    _ => {}
                }
            }
            PendingAction::FamilyPaused => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.inline_prompt = None;
                    return vec![Effect::FamilyContinue { block_id: bid }];
                }
                KeyCode::Esc => prompt.focused = false,
                _ => {}
            },
            PendingAction::Question {
                request_id, fields, ..
            } => {
                let req_id = request_id.clone();
                let fields = fields.clone();
                if fields.is_empty() {
                    match key.code {
                        KeyCode::Enter => {
                            self.inline_prompt = None;
                            return vec![Effect::BlockAction {
                                block_id: bid,
                                action: BlockAction::Answer(AnswerQuestion {
                                    request_id: req_id,
                                    answer: Answer::closed(AnswerAction::Accept),
                                }),
                            }];
                        }
                        KeyCode::Esc => {
                            self.inline_prompt = None;
                            return vec![Effect::BlockAction {
                                block_id: bid,
                                action: BlockAction::Answer(AnswerQuestion {
                                    request_id: req_id,
                                    answer: Answer::closed(AnswerAction::Decline),
                                }),
                            }];
                        }
                        _ => {}
                    }
                    return vec![];
                }

                let idx = prompt.selected.min(fields.len() - 1);
                let field = &fields[idx];

                match key.code {
                    KeyCode::Esc => {
                        prompt.focused = false;
                        return vec![];
                    }
                    KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.inline_prompt = None;
                        return vec![Effect::BlockAction {
                            block_id: bid,
                            action: BlockAction::Answer(AnswerQuestion {
                                request_id: req_id,
                                answer: Answer::closed(AnswerAction::Decline),
                            }),
                        }];
                    }
                    _ => {}
                }

                match &field.input {
                    FieldInput::Choice {
                        options, multiple, ..
                    } => match key.code {
                        KeyCode::Up => {
                            prompt.option_cursor = prompt.option_cursor.saturating_sub(1);
                        }
                        KeyCode::Down => {
                            prompt.option_cursor =
                                (prompt.option_cursor + 1).min(options.len().saturating_sub(1));
                        }
                        KeyCode::Char(' ') if *multiple => {
                            if let Some(opt) = options.get(prompt.option_cursor) {
                                let entry = prompt
                                    .question_values
                                    .entry(field.id.clone())
                                    .or_insert_with(|| AnswerValue::Many(vec![]));
                                if let AnswerValue::Many(list) = entry {
                                    if let Some(pos) = list.iter().position(|v| v == &opt.value) {
                                        list.remove(pos);
                                    } else {
                                        list.push(opt.value.clone());
                                    }
                                }
                            }
                        }
                        KeyCode::Enter => {
                            if !*multiple && let Some(opt) = options.get(prompt.option_cursor) {
                                prompt
                                    .question_values
                                    .insert(field.id.clone(), AnswerValue::Text(opt.value.clone()));
                            }
                            if idx + 1 < fields.len() {
                                prompt.selected = idx + 1;
                                prompt.option_cursor = 0;
                                prompt.field_input = initial_field_text(
                                    &fields[prompt.selected],
                                    &prompt.question_values,
                                );
                            } else {
                                let values = prompt.question_values.clone();
                                self.inline_prompt = None;
                                return vec![Effect::BlockAction {
                                    block_id: bid,
                                    action: BlockAction::Answer(AnswerQuestion {
                                        request_id: req_id,
                                        answer: Answer {
                                            action: AnswerAction::Accept,
                                            values,
                                        },
                                    }),
                                }];
                            }
                        }
                        _ => {}
                    },
                    FieldInput::Boolean { .. } => match key.code {
                        KeyCode::Left | KeyCode::Char('y') | KeyCode::Char('Y') => {
                            prompt
                                .question_values
                                .insert(field.id.clone(), AnswerValue::Bool(true));
                        }
                        KeyCode::Right | KeyCode::Char('n') | KeyCode::Char('N') => {
                            prompt
                                .question_values
                                .insert(field.id.clone(), AnswerValue::Bool(false));
                        }
                        KeyCode::Enter => {
                            prompt
                                .question_values
                                .entry(field.id.clone())
                                .or_insert(AnswerValue::Bool(true));
                            if idx + 1 < fields.len() {
                                prompt.selected = idx + 1;
                                prompt.option_cursor = 0;
                                prompt.field_input = initial_field_text(
                                    &fields[prompt.selected],
                                    &prompt.question_values,
                                );
                            } else {
                                let values = prompt.question_values.clone();
                                self.inline_prompt = None;
                                return vec![Effect::BlockAction {
                                    block_id: bid,
                                    action: BlockAction::Answer(AnswerQuestion {
                                        request_id: req_id,
                                        answer: Answer {
                                            action: AnswerAction::Accept,
                                            values,
                                        },
                                    }),
                                }];
                            }
                        }
                        _ => {}
                    },
                    FieldInput::Text { .. } | FieldInput::Number { .. } => match key.code {
                        KeyCode::Backspace => {
                            prompt.field_input.pop();
                        }
                        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                            prompt.field_input.push(c);
                        }
                        KeyCode::Enter => {
                            let val = prompt.field_input.trim().to_owned();
                            if matches!(field.input, FieldInput::Number { .. }) {
                                if let Ok(n) = val.parse::<f64>() {
                                    prompt
                                        .question_values
                                        .insert(field.id.clone(), AnswerValue::Number(n));
                                } else if !val.is_empty() {
                                    self.set_notice("Please enter a valid number", true);
                                    return vec![];
                                }
                            } else if !val.is_empty() {
                                prompt
                                    .question_values
                                    .insert(field.id.clone(), AnswerValue::Text(val));
                            }
                            if idx + 1 < fields.len() {
                                prompt.selected = idx + 1;
                                prompt.option_cursor = 0;
                                prompt.field_input = initial_field_text(
                                    &fields[prompt.selected],
                                    &prompt.question_values,
                                );
                            } else {
                                let values = prompt.question_values.clone();
                                self.inline_prompt = None;
                                return vec![Effect::BlockAction {
                                    block_id: bid,
                                    action: BlockAction::Answer(AnswerQuestion {
                                        request_id: req_id,
                                        answer: Answer {
                                            action: AnswerAction::Accept,
                                            values,
                                        },
                                    }),
                                }];
                            }
                        }
                        _ => {}
                    },
                }
            }
        }
        vec![]
    }

    fn handle_modal_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let modal = self.modal.take().unwrap();
        match modal {
            Modal::Help => {
                if !matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::F(1)
                ) {
                    self.modal = Some(Modal::Help);
                }
                vec![]
            }
            Modal::Palette {
                mut filter,
                kind,
                mut selected,
            } => {
                let entries = self.palette_entries(&filter, kind);
                match key.code {
                    KeyCode::Esc => return vec![],
                    KeyCode::Up => {
                        selected = selected.saturating_sub(1);
                    }
                    KeyCode::Down if !entries.is_empty() => {
                        selected = (selected + 1).min(entries.len() - 1);
                    }
                    KeyCode::Backspace => {
                        filter.pop();
                        selected = 0;
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        filter.push(c);
                        selected = 0;
                    }
                    KeyCode::Enter => {
                        if let Some(entry) = entries.into_iter().nth(selected) {
                            return self.execute_palette_entry(entry);
                        }
                        return vec![];
                    }
                    _ => {}
                }
                self.modal = Some(Modal::Palette {
                    filter,
                    kind,
                    selected,
                });
                vec![]
            }
            Modal::Picker {
                title,
                kind,
                mut filter,
                items,
                mut selected,
            } => {
                let filtered = filter_picker_items(&items, &filter);
                match key.code {
                    KeyCode::Esc => return vec![],
                    KeyCode::Up => selected = selected.saturating_sub(1),
                    KeyCode::Down if !filtered.is_empty() => {
                        selected = (selected + 1).min(filtered.len() - 1);
                    }
                    KeyCode::Backspace => {
                        filter.pop();
                        selected = 0;
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        filter.push(c);
                        selected = 0;
                    }
                    KeyCode::Enter => {
                        if let Some(chosen) = filtered.get(selected) {
                            let id = chosen.id.clone();
                            let label = chosen.label.clone();
                            return self.apply_picker_choice(kind, &id, &label);
                        }
                        return vec![];
                    }
                    _ => {}
                }
                self.modal = Some(Modal::Picker {
                    title,
                    kind,
                    filter,
                    items,
                    selected,
                });
                vec![]
            }
            Modal::NewChat(mut form) => {
                let runners = self.online_runner_nodes().len();
                match key.code {
                    KeyCode::Esc => return vec![],
                    KeyCode::Tab | KeyCode::Down => {
                        form.focused_field = (form.focused_field + 1) % 7;
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        form.focused_field = (form.focused_field + 6) % 7;
                    }
                    KeyCode::Left => match form.focused_field {
                        2 => {
                            form.harness_idx = (form.harness_idx + HarnessKind::ALL.len() - 1)
                                % HarnessKind::ALL.len();
                        }
                        3 => {
                            form.perm_idx = (form.perm_idx + PermissionMode::ALL.len() - 1)
                                % PermissionMode::ALL.len();
                        }
                        4 => {
                            let n = runners + 1;
                            form.node_idx = (form.node_idx + n - 1) % n;
                        }
                        _ => {}
                    },
                    KeyCode::Right => match form.focused_field {
                        2 => form.harness_idx = (form.harness_idx + 1) % HarnessKind::ALL.len(),
                        3 => form.perm_idx = (form.perm_idx + 1) % PermissionMode::ALL.len(),
                        4 => form.node_idx = (form.node_idx + 1) % (runners + 1),
                        _ => {}
                    },
                    KeyCode::Backspace => match form.focused_field {
                        0 => {
                            form.branch.pop();
                        }
                        1 => {
                            form.parent_branch.pop();
                        }
                        5 => {
                            form.title.pop();
                        }
                        6 => {
                            form.prompt.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match form.focused_field {
                            0 => form.branch.push(c),
                            1 => form.parent_branch.push(c),
                            5 => form.title.push(c),
                            6 => form.prompt.push(c),
                            _ => {}
                        }
                    }
                    KeyCode::Enter => {
                        let Some(pid) = self.active_project_id else {
                            self.set_notice("No project selected", true);
                            return vec![];
                        };
                        let branch = form.branch.trim().to_owned();
                        if branch.is_empty() {
                            self.set_notice("Branch name is required", true);
                            self.modal = Some(Modal::NewChat(form));
                            return vec![];
                        }
                        let harness = HarnessKind::ALL[form.harness_idx];
                        let perm = PermissionMode::ALL[form.perm_idx];
                        let target_node_id = if form.node_idx == 0 {
                            None
                        } else {
                            self.online_runner_nodes()
                                .get(form.node_idx - 1)
                                .map(|n| n.id)
                        };
                        let prompt =
                            (!form.prompt.trim().is_empty()).then(|| form.prompt.trim().to_owned());
                        let title = if !form.title.trim().is_empty() {
                            form.title.trim().to_owned()
                        } else if let Some(p) = &prompt {
                            short_title(p)
                        } else {
                            format!("Chat on {branch}")
                        };
                        let parent_branch = (!form.parent_branch.trim().is_empty()
                            && form.parent_branch.trim() != branch)
                            .then(|| form.parent_branch.trim().to_owned());
                        self.default_harness = harness;
                        self.default_permission = perm;
                        self.default_node_id = target_node_id;
                        return vec![Effect::CreateBlock {
                            project_id: pid,
                            req: Box::new(CreateBlockRequest {
                                title,
                                branch,
                                parent_branch,
                                harness,
                                permission_mode: Some(perm),
                                model: self.default_model.clone(),
                                effort: self.default_effort,
                                use_browser: None,
                                desktop_mode: None,
                                target_node_id,
                                sandbox_backend_id: None,
                                prompt,
                                attachments: vec![],
                                step: None,
                                step_input: None,
                                task: None,
                                depends_on: vec![],
                            }),
                        }];
                    }
                    _ => {}
                }
                self.modal = Some(Modal::NewChat(form));
                vec![]
            }
            Modal::CommitDiff(mut st) => {
                match key.code {
                    KeyCode::Esc => return vec![],
                    KeyCode::Tab => {
                        st.focus_message = !st.focus_message;
                    }
                    KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        st.push = !st.push;
                    }
                    KeyCode::Char('g') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        if let Some(pid) = self.active_project_id {
                            st.suggesting = true;
                            st.error = None;
                            let branch = st.branch.clone();
                            self.modal = Some(Modal::CommitDiff(st));
                            return vec![Effect::SuggestCommit {
                                project_id: pid,
                                branch,
                            }];
                        }
                    }
                    KeyCode::F(2) => {
                        if let Some(pid) = self.active_project_id {
                            st.suggesting = true;
                            st.error = None;
                            let branch = st.branch.clone();
                            self.modal = Some(Modal::CommitDiff(st));
                            return vec![Effect::SuggestCommit {
                                project_id: pid,
                                branch,
                            }];
                        }
                    }
                    KeyCode::Up if !st.focus_message => {
                        st.scroll = st.scroll.saturating_sub(1);
                    }
                    KeyCode::Down if !st.focus_message => {
                        st.scroll = st.scroll.saturating_add(1);
                    }
                    KeyCode::PageUp => st.scroll = st.scroll.saturating_sub(12),
                    KeyCode::PageDown => st.scroll = st.scroll.saturating_add(12),
                    KeyCode::Char('k') if !st.focus_message => {
                        st.scroll = st.scroll.saturating_sub(1);
                    }
                    KeyCode::Char('j') if !st.focus_message => {
                        st.scroll = st.scroll.saturating_add(1);
                    }
                    KeyCode::Backspace if st.focus_message => {
                        st.message.pop();
                    }
                    KeyCode::Char(c)
                        if st.focus_message && !key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        st.message.push(c);
                    }
                    KeyCode::Enter => {
                        if !st.focus_message {
                            st.focus_message = true;
                        } else if st.message.trim().is_empty() {
                            st.error =
                                Some("Enter a commit message (or press Ctrl+G to suggest)".into());
                        } else if let Some(pid) = self.active_project_id {
                            let branch = st.branch.clone();
                            let message = st.message.trim().to_owned();
                            let push = st.push;
                            self.modal = Some(Modal::CommitDiff(st));
                            return vec![Effect::CommitBranch {
                                project_id: pid,
                                branch,
                                message,
                                push,
                            }];
                        }
                    }
                    _ => {}
                }
                self.modal = Some(Modal::CommitDiff(st));
                vec![]
            }
            Modal::Login(mut form) => {
                match key.code {
                    KeyCode::Esc => return vec![],
                    KeyCode::Tab | KeyCode::Down => {
                        form.focused_field = (form.focused_field + 1) % 3;
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        form.focused_field = (form.focused_field + 2) % 3;
                    }
                    KeyCode::Backspace => match form.focused_field {
                        0 => {
                            form.hub_url.pop();
                        }
                        1 => {
                            form.username.pop();
                        }
                        2 => {
                            form.password.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match form.focused_field {
                            0 => form.hub_url.push(c),
                            1 => form.username.push(c),
                            2 => form.password.push(c),
                            _ => {}
                        }
                    }
                    KeyCode::Enter => {
                        if form.focused_field < 2 {
                            form.focused_field += 1;
                        } else if form.hub_url.trim().is_empty() || form.username.trim().is_empty()
                        {
                            form.error = Some("Hub URL and username are required".into());
                        } else {
                            form.submitting = true;
                            form.error = None;
                            let hub_url = form.hub_url.trim().to_owned();
                            let username = form.username.trim().to_owned();
                            let password = form.password.clone();
                            self.modal = Some(Modal::Login(form));
                            return vec![Effect::Login {
                                hub_url,
                                username,
                                password,
                            }];
                        }
                    }
                    _ => {}
                }
                self.modal = Some(Modal::Login(form));
                vec![]
            }
        }
    }

    fn execute_palette_entry(&mut self, entry: PaletteEntry) -> Vec<Effect> {
        match entry {
            PaletteEntry::Project {
                id, default_branch, ..
            } => {
                self.active_project_id = Some(id);
                self.active_branch = Some(default_branch);
                self.active_block_id = None;
                self.block_detail = None;
                self.events.clear();
                self.live.clear();
                self.inline_prompt = None;
                vec![Effect::LoadProject { project_id: id }]
            }
            PaletteEntry::Branch { name, .. } => {
                self.active_branch = Some(name.clone());
                let latest = self
                    .blocks
                    .iter()
                    .filter(|b| b.branch == name && !b.reviewer)
                    .max_by_key(|b| b.updated_at)
                    .map(|b| b.id);
                if let Some(bid) = latest {
                    self.active_block_id = Some(bid);
                    vec![Effect::LoadBlock { block_id: bid }]
                } else {
                    self.active_block_id = None;
                    self.block_detail = None;
                    self.events.clear();
                    self.live.clear();
                    self.inline_prompt = None;
                    self.set_notice(
                        format!("Switched to branch {name} (type to start a chat)"),
                        false,
                    );
                    vec![]
                }
            }
            PaletteEntry::Chat { id, branch, .. } => {
                self.active_branch = Some(branch);
                self.active_block_id = Some(id);
                vec![Effect::LoadBlock { block_id: id }]
            }
            PaletteEntry::Command { slash, .. } => self.execute_slash(slash),
        }
    }

    fn apply_picker_choice(&mut self, kind: PickerKind, id: &str, label: &str) -> Vec<Effect> {
        match kind {
            PickerKind::Agent => {
                if let Some(h) = pick_harness(id) {
                    return self.set_harness(h);
                }
            }
            PickerKind::Model => {
                return self.set_model(Some(id.to_owned()));
            }
            PickerKind::Effort => {
                let effort = if id == "__default__" {
                    None
                } else {
                    pick_effort(id).flatten()
                };
                return self.set_effort(effort);
            }
            PickerKind::Permission => {
                if let Some(p) = pick_permission(id) {
                    return self.set_permission(p);
                }
            }
            PickerKind::Node => {
                let node_id = if id == "__auto__" {
                    None
                } else {
                    id.parse::<NodeId>().ok()
                };
                self.default_node_id = node_id;
                if let Some(bid) = self.active_block_id {
                    if let Some(nid) = node_id {
                        self.set_notice(format!("Node -> {label}"), false);
                        return vec![Effect::UpdateBlock {
                            block_id: bid,
                            patch: Box::new(UpdateBlockRequest {
                                target_node_id: Some(nid),
                                ..Default::default()
                            }),
                        }];
                    }
                    self.set_notice("Default node for new chats -> Auto", false);
                } else {
                    self.set_notice(format!("Default node -> {label}"), false);
                }
            }
            PickerKind::BranchMove => {
                let target = id.to_owned();
                if let Some(bid) = self.active_block_id {
                    self.set_notice(format!("Moving chat to {target}…"), false);
                    return vec![Effect::BlockAction {
                        block_id: bid,
                        action: BlockAction::Move(MoveChat {
                            branch: Some(target),
                            ..Default::default()
                        }),
                    }];
                } else {
                    self.active_branch = Some(target.clone());
                    self.set_notice(format!("Branch -> {target}"), false);
                }
            }
        }
        vec![]
    }

    fn set_harness(&mut self, harness: HarnessKind) -> Vec<Effect> {
        self.default_harness = harness;
        self.set_notice(format!("Agent -> {}", harness_label(harness)), false);
        let mut effects = vec![Effect::LoadAgentMeta {
            harness,
            node_id: self.default_node_id,
            block_id: self.active_block_id,
        }];
        if let Some(bid) = self.active_block_id {
            effects.push(Effect::UpdateBlock {
                block_id: bid,
                patch: Box::new(UpdateBlockRequest {
                    harness: Some(harness),
                    ..Default::default()
                }),
            });
        }
        effects
    }

    fn set_model(&mut self, model: Option<String>) -> Vec<Effect> {
        self.default_model = model.clone();
        self.set_notice(
            format!("Model -> {}", model.as_deref().unwrap_or("default")),
            false,
        );
        if let Some(bid) = self.active_block_id {
            vec![Effect::UpdateBlock {
                block_id: bid,
                patch: Box::new(UpdateBlockRequest {
                    model: Some(model),
                    ..Default::default()
                }),
            }]
        } else {
            vec![]
        }
    }

    fn set_effort(&mut self, effort: Option<Effort>) -> Vec<Effect> {
        self.default_effort = effort;
        self.set_notice(
            format!("Effort -> {}", effort.map_or("default", |e| e.as_str())),
            false,
        );
        if let Some(bid) = self.active_block_id {
            vec![Effect::UpdateBlock {
                block_id: bid,
                patch: Box::new(UpdateBlockRequest {
                    effort: Some(effort),
                    ..Default::default()
                }),
            }]
        } else {
            vec![]
        }
    }

    fn set_permission(&mut self, perm: PermissionMode) -> Vec<Effect> {
        self.default_permission = perm;
        self.set_notice(format!("Permissions -> {perm}"), false);
        if let Some(bid) = self.active_block_id {
            vec![Effect::UpdateBlock {
                block_id: bid,
                patch: Box::new(UpdateBlockRequest {
                    permission_mode: Some(perm),
                    ..Default::default()
                }),
            }]
        } else {
            vec![]
        }
    }

    pub fn submit_text(&mut self, raw: String) -> Vec<Effect> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return vec![];
        }
        self.composer.push_history(trimmed);

        let avail = self.all_slash_commands();
        if let Some(parsed) = parse_builtin(trimmed, &avail) {
            return self.execute_slash(parsed);
        }

        let step = self.composer.step.take();
        self.send_or_create_chat(trimmed.to_owned(), step)
    }

    fn execute_slash(&mut self, cmd: ParsedSlash) -> Vec<Effect> {
        match cmd {
            ParsedSlash::Step { step, prompt } => {
                if prompt.is_empty() {
                    self.composer.step = Some(step);
                    self.set_notice(format!("Step set to /{step} — type your message"), false);
                    vec![]
                } else {
                    self.send_or_create_chat(prompt, Some(step))
                }
            }
            ParsedSlash::Clear { rest } => {
                let Some(bid) = self.active_block_id else {
                    self.set_notice("No active chat to clear", true);
                    return vec![];
                };
                let mut effects = vec![Effect::ClearBlock { block_id: bid }];
                if !rest.is_empty() {
                    effects.push(Effect::SendPrompt {
                        block_id: bid,
                        text: rest,
                        step: self.composer.step.take(),
                    });
                }
                effects
            }
            ParsedSlash::Stop => {
                if let Some(bid) = self.active_block_id {
                    self.set_notice("Stopping agent…", false);
                    vec![Effect::BlockAction {
                        block_id: bid,
                        action: BlockAction::Cancel,
                    }]
                } else {
                    self.set_notice("No active chat", true);
                    vec![]
                }
            }
            ParsedSlash::Agent { arg } => {
                if arg.is_empty() {
                    self.open_picker(PickerKind::Agent);
                    vec![]
                } else if let Some(h) = pick_harness(&arg) {
                    self.set_harness(h)
                } else {
                    self.set_notice(
                        format!(
                            "Unknown agent {arg:?} (try claude, codex, antigravity, opencode…)"
                        ),
                        true,
                    );
                    vec![]
                }
            }
            ParsedSlash::Model { arg } => {
                if arg.is_empty() {
                    self.open_picker(PickerKind::Model);
                    vec![]
                } else if arg.eq_ignore_ascii_case("default") {
                    self.set_notice("Pick a specific model name (use /model to choose)", true);
                    vec![]
                } else {
                    self.set_model(Some(arg))
                }
            }
            ParsedSlash::Effort { arg } => {
                if arg.is_empty() {
                    self.open_picker(PickerKind::Effort);
                    vec![]
                } else if let Some(eff) = pick_effort(&arg) {
                    self.set_effort(eff)
                } else {
                    self.set_notice(
                        format!(
                            "Unknown effort {arg:?} (try low, medium, high, xhigh, max, default)"
                        ),
                        true,
                    );
                    vec![]
                }
            }
            ParsedSlash::Permission { arg } => {
                if arg.is_empty() {
                    self.open_picker(PickerKind::Permission);
                    vec![]
                } else if let Some(p) = pick_permission(&arg) {
                    self.set_permission(p)
                } else {
                    self.set_notice("Use: auto, ask, or bypass", true);
                    vec![]
                }
            }
            ParsedSlash::Branch { arg } => {
                if arg.is_empty() {
                    self.open_picker(PickerKind::BranchMove);
                    vec![]
                } else {
                    self.apply_picker_choice(PickerKind::BranchMove, &arg, &arg)
                }
            }
            ParsedSlash::Node { arg } => {
                if arg.is_empty() {
                    self.open_picker(PickerKind::Node);
                    vec![]
                } else if let Some(n) = self
                    .nodes
                    .iter()
                    .find(|n| n.name.eq_ignore_ascii_case(&arg))
                {
                    let id = n.id.to_string();
                    let label = n.name.clone();
                    self.apply_picker_choice(PickerKind::Node, &id, &label)
                } else {
                    self.set_notice(format!("Node {arg:?} not found"), true);
                    vec![]
                }
            }
            ParsedSlash::Projects => {
                self.open_palette(PaletteFilter::Projects);
                vec![]
            }
            ParsedSlash::Branches => {
                self.open_palette(PaletteFilter::Branches);
                vec![]
            }
            ParsedSlash::Chats => {
                self.open_palette(PaletteFilter::Chats);
                vec![]
            }
            ParsedSlash::NewChat { branch } => {
                self.open_new_chat(branch);
                vec![]
            }
            ParsedSlash::Commit | ParsedSlash::Diff => self.open_commit_diff(),
            ParsedSlash::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                if !self.sidebar_open {
                    self.sidebar_focus = false;
                }
                vec![]
            }
            ParsedSlash::ToggleTools => {
                self.expand_all_tools = !self.expand_all_tools;
                if !self.expand_all_tools {
                    self.expanded_tools.clear();
                }
                vec![]
            }
            ParsedSlash::Reconnect => {
                self.set_notice("Reconnecting to Hub…", false);
                vec![
                    Effect::ReconnectWs {
                        hub_url: self.hub_url.clone(),
                        token: self.api_token.clone(),
                        force: true,
                    },
                    Effect::Bootstrap,
                ]
            }
            ParsedSlash::Login => {
                self.open_login_modal(None);
                vec![]
            }
            ParsedSlash::Help => {
                self.modal = Some(Modal::Help);
                vec![]
            }
            ParsedSlash::Quit => vec![Effect::Quit],
        }
    }

    fn send_or_create_chat(&mut self, text: String, step: Option<StepKind>) -> Vec<Effect> {
        self.auto_follow = true;
        if let Some(bid) = self.active_block_id {
            return vec![Effect::SendPrompt {
                block_id: bid,
                text,
                step,
            }];
        }
        let Some(pid) = self.active_project_id else {
            self.set_notice("Select or create a project first (Ctrl+K)", true);
            return vec![];
        };
        let branch = self.current_branch_name();
        let req = CreateBlockRequest {
            title: short_title(&text),
            branch,
            parent_branch: None,
            harness: self.default_harness,
            permission_mode: Some(self.default_permission),
            model: self.default_model.clone(),
            effort: self.default_effort,
            use_browser: None,
            desktop_mode: None,
            target_node_id: self.default_node_id,
            sandbox_backend_id: None,
            prompt: Some(text),
            attachments: vec![],
            step,
            step_input: None,
            task: None,
            depends_on: vec![],
        };
        vec![Effect::CreateBlock {
            project_id: pid,
            req: Box::new(req),
        }]
    }
}

fn short_title(prompt: &str) -> String {
    let first = prompt.lines().next().unwrap_or(prompt).trim();
    let mut out = String::new();
    for ch in first.chars().take(52) {
        out.push(ch);
    }
    if first.chars().count() > 52 {
        out.push('…');
    }
    if out.is_empty() {
        "New chat".into()
    } else {
        out
    }
}

/// Shared picker filter used by both `state.rs` (selection) and `render.rs` (display).
pub fn filter_picker_items<'a>(items: &'a [PickerItem], filter: &str) -> Vec<&'a PickerItem> {
    let q = filter.trim().to_ascii_lowercase();
    items
        .iter()
        .filter(|it| {
            q.is_empty()
                || fuzzy_match(
                    &format!("{} {}", it.label, it.detail).to_ascii_lowercase(),
                    &q,
                )
        })
        .collect()
}

/// Prefer `AllowOnce`, then `AllowAlways`, falling back to the first option.
pub fn preferred_allow_option(options: &[ApprovalOption]) -> Option<String> {
    options
        .iter()
        .find(|o| o.kind == ApprovalKind::AllowOnce)
        .or_else(|| options.iter().find(|o| o.kind == ApprovalKind::AllowAlways))
        .or_else(|| options.first())
        .map(|o| o.id.clone())
}

fn fuzzy_match(haystack: &str, needle: &str) -> bool {
    if haystack.contains(needle) {
        return true;
    }
    let mut chars = needle.chars();
    let Some(mut want) = chars.next() else {
        return true;
    };
    for h in haystack.chars() {
        if h == want {
            match chars.next() {
                Some(next) => want = next,
                None => return true,
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ids::SessionEventId;
    use turnout_protocol::model::{ApprovalKind, ApprovalOption, SessionPayload};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn sample_block(project_id: ProjectId, branch: &str) -> Block {
        Block {
            id: BlockId::new(),
            project_id,
            branch: branch.into(),
            parent_branch: None,
            title: "Test chat".into(),
            status: BlockStatus::Completed,
            harness: HarnessKind::ClaudeCode,
            permission_mode: PermissionMode::Auto,
            target_node_id: None,
            model: None,
            effort: None,
            use_browser: true,
            desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            files_changed: 0,
            lines_added: 0,
            lines_deleted: 0,
            created_at: 100,
            updated_at: 100,
            pinned_at: None,
            work: None,
            reconciling: false,
            task: None,
            reviewer: false,
            started_by: None,
            family_paused: false,
            plan: None,
        }
    }

    #[test]
    fn composer_editing_multiline_and_history() {
        let mut c = ComposerState::default();
        c.insert_str("hello world");
        assert_eq!(c.text, "hello world");
        c.delete_word_back();
        assert_eq!(c.text, "hello ");
        c.insert_char('\n');
        c.insert_str("second");
        assert_eq!(c.cursor_line_col(), (1, 6));
        assert!(c.move_up());
        assert_eq!(c.cursor_line_col(), (0, 6));
        assert!(c.move_down());
        assert_eq!(c.cursor_line_col(), (1, 6));

        c.push_history("first msg");
        c.push_history("second msg");
        c.clear();
        c.history_prev();
        assert_eq!(c.text, "second msg");
        c.history_prev();
        assert_eq!(c.text, "first msg");
        c.history_next();
        assert_eq!(c.text, "second msg");
        c.history_next();
        assert_eq!(c.text, "");
    }

    #[test]
    fn double_ctrl_c_exits_and_first_clears_input() {
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        app.composer.insert_str("draft");
        let eff = app.handle_key(ctrl('c'));
        assert!(eff.is_empty());
        assert!(app.composer.text.is_empty());

        // First Ctrl+C on empty composer warns.
        let eff = app.handle_key(ctrl('c'));
        assert!(eff.is_empty());
        assert!(app.last_ctrl_c.is_some());

        // Second Ctrl+C quits.
        let eff = app.handle_key(ctrl('c'));
        assert!(matches!(eff.as_slice(), [Effect::Quit]));
    }

    #[test]
    fn slash_commands_emit_expected_effects() {
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        let pid = ProjectId::new();
        let b = sample_block(pid, "main");
        let bid = b.id;
        app.active_project_id = Some(pid);
        app.active_block_id = Some(bid);
        app.blocks.push(b);

        // `/plan` with args sends prompt with Plan step.
        let eff = app.submit_text("/plan design the tui".into());
        assert!(matches!(
            eff.as_slice(),
            [Effect::SendPrompt {
                block_id,
                text,
                step: Some(StepKind::Plan),
            }] if *block_id == bid && text == "design the tui"
        ));

        // `/model sonnet` updates block model.
        let eff = app.submit_text("/model sonnet".into());
        assert!(matches!(
            eff.as_slice(),
            [Effect::UpdateBlock { block_id, patch }]
                if *block_id == bid && patch.model == Some(Some("sonnet".into()))
        ));

        // `/stop` cancels block.
        let eff = app.submit_text("/stop".into());
        assert!(matches!(
            eff.as_slice(),
            [Effect::BlockAction {
                block_id,
                action: BlockAction::Cancel,
            }] if *block_id == bid
        ));

        // `/clear` clears block.
        let eff = app.submit_text("/clear".into());
        assert!(matches!(
            eff.as_slice(),
            [Effect::ClearBlock { block_id }] if *block_id == bid
        ));
    }

    #[test]
    fn inline_approval_prompt_resolves_with_enter_or_number() {
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        let pid = ProjectId::new();
        let b = sample_block(pid, "main");
        let bid = b.id;
        app.active_project_id = Some(pid);
        app.active_block_id = Some(bid);
        app.blocks.push(b);

        let ev = SessionEvent {
            id: SessionEventId::new(),
            block_id: bid,
            seq: 1,
            event_type: turnout_protocol::model::SessionEventType::ApprovalReq,
            payload: SessionPayload::ApprovalReq {
                request_id: "r1".into(),
                title: "Run cargo test".into(),
                options: vec![
                    ApprovalOption {
                        id: "allow_once".into(),
                        name: "Allow once".into(),
                        kind: ApprovalKind::AllowOnce,
                    },
                    ApprovalOption {
                        id: "allow_always".into(),
                        name: "Allow always".into(),
                        kind: ApprovalKind::AllowAlways,
                    },
                ],
            },
            turn: None,
            created_at: 1000,
        };
        app.apply_server_event(ServerEvent::SessionEventAppended { event: ev });
        assert!(app.inline_prompt.is_some());

        // Move down to option 2 and press Enter.
        assert!(app.handle_key(key(KeyCode::Down)).is_empty());
        let eff = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            eff.as_slice(),
            [Effect::BlockAction {
                block_id,
                action: BlockAction::Approve {
                    request_id: Some(r),
                    choice: Some(c),
                },
            }] if *block_id == bid && r == "r1" && c == "allow_always"
        ));
        assert!(app.inline_prompt.is_none());
    }

    #[test]
    fn palette_shortcut_opens_and_filters() {
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        app.projects.push(Project {
            id: ProjectId::new(),
            name: "alpha-service".into(),
            bare_repo_path: "/tmp/a".into(),
            origin_url: None,
            forge: None,
            repo: None,
            default_branch: "main".into(),
            default_use_browser: true,
            default_desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            created_at: 0,
        });
        app.handle_key(ctrl('k'));
        assert!(matches!(app.modal, Some(Modal::Palette { .. })));
        let found = app.palette_entries("alp", PaletteFilter::Projects);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn inline_question_and_credential_prompts_work() {
        use turnout_protocol::ids::{CredentialId, GrantId};
        use turnout_protocol::questions::ChoiceOption;

        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        let pid = ProjectId::new();
        let b = sample_block(pid, "main");
        let bid = b.id;
        app.active_project_id = Some(pid);
        app.active_block_id = Some(bid);
        app.blocks.push(b);

        // Agent question with single-choice field
        let q_ev = SessionEvent {
            id: SessionEventId::new(),
            block_id: bid,
            seq: 1,
            event_type: turnout_protocol::model::SessionEventType::Question,
            payload: SessionPayload::Question {
                request_id: "q-1".into(),
                message: "Pick database".into(),
                fields: vec![QuestionField {
                    id: "db".into(),
                    title: Some("Database".into()),
                    description: None,
                    required: true,
                    input: FieldInput::Choice {
                        options: vec![
                            ChoiceOption {
                                value: "pg".into(),
                                label: "Postgres".into(),
                                description: None,
                            },
                            ChoiceOption {
                                value: "sqlite".into(),
                                label: "SQLite".into(),
                                description: None,
                            },
                        ],
                        multiple: false,
                        default: vec![],
                        other: None,
                    },
                }],
                url: None,
                answer_later: false,
            },
            turn: None,
            created_at: 1000,
        };
        app.apply_server_event(ServerEvent::SessionEventAppended { event: q_ev });
        assert!(matches!(
            app.inline_prompt.as_ref().map(|p| &p.action),
            Some(PendingAction::Question { .. })
        ));
        // Arrow down to SQLite and submit with Enter
        app.handle_key(key(KeyCode::Down));
        let eff = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            eff.as_slice(),
            [Effect::BlockAction {
                block_id,
                action: BlockAction::Answer(ans),
            }] if *block_id == bid
                && ans.request_id == "q-1"
                && ans.answer.values.get("db") == Some(&AnswerValue::Text("sqlite".into()))
        ));

        // Credential request -> Allow with 'y'
        let req_id = GrantId::new();
        let c_ev = SessionEvent {
            id: SessionEventId::new(),
            block_id: bid,
            seq: 2,
            event_type: turnout_protocol::model::SessionEventType::CredentialReq,
            payload: SessionPayload::CredentialReq {
                request_id: req_id,
                credential_id: CredentialId::new(),
                name: "GitHub".into(),
                tool: "gh".into(),
                reason: "push PR".into(),
            },
            turn: None,
            created_at: 2000,
        };
        app.apply_server_event(ServerEvent::SessionEventAppended { event: c_ev });
        let eff = app.handle_key(key(KeyCode::Char('y')));
        assert!(matches!(
            eff.as_slice(),
            [Effect::AnswerCredential {
                block_id,
                request_id,
                allow: true,
            }] if *block_id == bid && *request_id == req_id
        ));
    }

    #[test]
    fn commit_diff_modal_and_new_chat_modal_emit_effects() {
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        let pid = ProjectId::new();
        app.projects.push(Project {
            id: pid,
            name: "demo".into(),
            bare_repo_path: "/tmp/demo".into(),
            origin_url: None,
            forge: None,
            repo: None,
            default_branch: "main".into(),
            default_use_browser: true,
            default_desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            created_at: 0,
        });
        app.active_project_id = Some(pid);
        app.active_branch = Some("feat/tui".into());

        // Ctrl+G opens CommitDiff and requests diff
        let eff = app.handle_key(ctrl('g'));
        assert!(matches!(
            eff.as_slice(),
            [Effect::LoadDiff { project_id, branch }] if *project_id == pid && branch == "feat/tui"
        ));
        // Tab focuses commit message, type message, Enter commits
        app.handle_key(key(KeyCode::Tab));
        for ch in "feat: add tui".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        let eff = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            eff.as_slice(),
            [Effect::CommitBranch {
                project_id,
                branch,
                message,
                push: false,
            }] if *project_id == pid && branch == "feat/tui" && message == "feat: add tui"
        ));

        // Close modal and open NewChat via Ctrl+N
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(ctrl('n'));
        assert!(matches!(app.modal, Some(Modal::NewChat(_))));
        let eff = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            eff.as_slice(),
            [Effect::CreateBlock { project_id, req }]
                if *project_id == pid && req.branch == "feat/tui"
        ));
    }

    #[test]
    fn approval_y_prefers_allow_once_over_leading_reject_option() {
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        let pid = ProjectId::new();
        let b = sample_block(pid, "main");
        let bid = b.id;
        app.active_project_id = Some(pid);
        app.active_block_id = Some(bid);
        app.blocks.push(b);

        let ev = SessionEvent {
            id: SessionEventId::new(),
            block_id: bid,
            seq: 1,
            event_type: turnout_protocol::model::SessionEventType::ApprovalReq,
            payload: SessionPayload::ApprovalReq {
                request_id: "r-order".into(),
                title: "Run cmd".into(),
                options: vec![
                    ApprovalOption {
                        id: "deny".into(),
                        name: "Reject".into(),
                        kind: ApprovalKind::RejectOnce,
                    },
                    ApprovalOption {
                        id: "always".into(),
                        name: "Allow always".into(),
                        kind: ApprovalKind::AllowAlways,
                    },
                    ApprovalOption {
                        id: "once".into(),
                        name: "Allow once".into(),
                        kind: ApprovalKind::AllowOnce,
                    },
                ],
            },
            turn: None,
            created_at: 1000,
        };
        app.apply_server_event(ServerEvent::SessionEventAppended { event: ev });
        let eff = app.handle_key(key(KeyCode::Char('y')));
        assert!(matches!(
            eff.as_slice(),
            [Effect::BlockAction {
                action: BlockAction::Approve {
                    choice: Some(c),
                    ..
                },
                ..
            }] if c == "once"
        ));
    }

    #[test]
    fn multifield_question_commits_text_input_on_tab() {
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        let pid = ProjectId::new();
        let b = sample_block(pid, "main");
        let bid = b.id;
        app.active_project_id = Some(pid);
        app.active_block_id = Some(bid);
        app.blocks.push(b);

        let ev = SessionEvent {
            id: SessionEventId::new(),
            block_id: bid,
            seq: 1,
            event_type: turnout_protocol::model::SessionEventType::Question,
            payload: SessionPayload::Question {
                request_id: "q-multi".into(),
                message: "Config".into(),
                fields: vec![
                    QuestionField {
                        id: "name".into(),
                        title: Some("Name".into()),
                        description: None,
                        required: true,
                        input: FieldInput::Text {
                            format: None,
                            default: None,
                        },
                    },
                    QuestionField {
                        id: "count".into(),
                        title: Some("Count".into()),
                        description: None,
                        required: false,
                        input: FieldInput::Number {
                            integer: true,
                            minimum: None,
                            maximum: None,
                            default: None,
                        },
                    },
                ],
                url: None,
                answer_later: false,
            },
            turn: None,
            created_at: 1000,
        };
        app.apply_server_event(ServerEvent::SessionEventAppended { event: ev });
        for c in "demo".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        // Tab advances to field 2 and MUST persist "demo" into question_values["name"].
        app.handle_key(key(KeyCode::Tab));
        for c in "42".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        let eff = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            eff.as_slice(),
            [Effect::BlockAction {
                action: BlockAction::Answer(ans),
                ..
            }] if ans.answer.values.get("name") == Some(&AnswerValue::Text("demo".into()))
                && ans.answer.values.get("count") == Some(&AnswerValue::Number(42.0))
        ));
    }

    #[test]
    fn picker_fuzzy_filter_shared_and_node_auto_hidden_for_active_block() {
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        app.open_picker(PickerKind::Agent);
        let Some(Modal::Picker { items, .. }) = &app.modal else {
            panic!()
        };
        let found = filter_picker_items(items, "cc");
        assert!(found.iter().any(|i| i.id == "claude_code"));

        // Node picker offers Auto when no block is active, omits it when a block is active.
        app.open_picker(PickerKind::Node);
        let Some(Modal::Picker { items, .. }) = &app.modal else {
            panic!()
        };
        assert!(items.iter().any(|i| i.id == "__auto__"));

        let pid = ProjectId::new();
        let b = sample_block(pid, "main");
        app.active_block_id = Some(b.id);
        app.blocks.push(b);
        app.open_picker(PickerKind::Node);
        let Some(Modal::Picker { items, .. }) = &app.modal else {
            panic!()
        };
        assert!(!items.iter().any(|i| i.id == "__auto__"));
    }

    #[test]
    fn composer_display_col_tracks_wide_chars() {
        let mut c = ComposerState::default();
        c.insert_str("hi 👋a");
        // "hi " = 3, "👋" = 2, "a" = 1 -> display col 6 (whereas chars().count() is 5)
        assert_eq!(c.cursor_line_display_col(), (0, 6));
    }
}
