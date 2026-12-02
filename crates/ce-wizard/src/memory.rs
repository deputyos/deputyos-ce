// SPDX-License-Identifier: Apache-2.0
//! What the agent knows about its owner, and its personality.
//!
//! **Memory**: what the assistant remembers, as items the owner can read,
//! change or forget, and take away as a file:
//! - Hermes' own memory (`<data>/memories/USER.md`: about you, and
//!   `MEMORY.md`: its notes), one item per entry (Hermes separates entries
//!   with a line holding `§`);
//! - GBrain pages, once GBrain is set up (`deputyctl gbrain setup`).
//!
//! **Personality** (`GET/PUT /api/v1/persona`): warm, straight to the point
//! or playful, plus the owner's own notes, written as a marked section of
//! the platform's instructions (Hermes' `SOUL.md`, OpenClaw's workspace
//! `AGENTS.md`). Until the first chat has been a short get-to-know-you
//! (`intro_done`), the section asks for it; once the assistant has saved
//! the owner's name, `intro_done` is set and the request leaves the
//! instructions.

use std::path::{Path, PathBuf};

use axum::extract::{Path as UrlPath, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest as _;

use crate::assistant::{self, Platform};
use crate::routes::AppState;

/// How Hermes separates memory entries.
const DELIMITER: &str = "\n§\n";

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub id: String,
    /// `about_you`, `note` or `page`.
    pub kind: String,
    pub title: String,
    pub text: String,
    pub updated_at: Option<String>,
    /// `assistant` (its own memory) or `notes` (GBrain).
    pub source: String,
}

fn hash(text: &str) -> String {
    let digest = sha2::Sha256::digest(text.as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

/// Hermes' memory files.
pub struct Files {
    pub dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Files {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("memories"),
            data_dir: data_dir.to_path_buf(),
        }
    }

    fn path(&self, kind: &str) -> PathBuf {
        self.dir.join(if kind == "about_you" {
            "USER.md"
        } else {
            "MEMORY.md"
        })
    }

    pub fn entries(&self, kind: &str) -> Vec<String> {
        std::fs::read_to_string(self.path(kind))
            .unwrap_or_default()
            .split(DELIMITER)
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(str::to_string)
            .collect()
    }

    fn save(&self, kind: &str, entries: &[String]) -> anyhow::Result<()> {
        assistant::write_platform_file(&self.path(kind), &entries.join(DELIMITER), &self.data_dir)
    }

    fn modified(&self, kind: &str) -> Option<String> {
        let at = std::fs::metadata(self.path(kind)).ok()?.modified().ok()?;
        let secs = at.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        Some(assistant::rfc3339(secs))
    }
}

fn entry_id(kind: &str, entry: &str) -> String {
    let prefix = if kind == "about_you" { "u" } else { "m" };
    format!("{prefix}-{}", hash(entry))
}

fn title_of(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let line = line.trim_start_matches('#').trim();
    let mut title: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        title.push('…');
    }
    title
}

/// Everything it remembers.
pub async fn items(files: &Files, brain: Option<&dyn assistant::Brain>) -> Vec<Item> {
    let mut out = Vec::new();
    for kind in ["about_you", "note"] {
        let updated = files.modified(kind);
        for entry in files.entries(kind) {
            let text = entry.trim().to_string();
            out.push(Item {
                id: entry_id(kind, &entry),
                kind: kind.into(),
                title: title_of(&text),
                text,
                updated_at: updated.clone(),
                source: "assistant".into(),
            });
        }
    }
    if let Some(brain) = brain {
        match brain.pages().await {
            Ok(pages) => {
                for page in pages {
                    out.push(Item {
                        id: format!("p-{}", hex(&page.slug)),
                        kind: "page".into(),
                        title: page.title,
                        text: page.text,
                        updated_at: page.updated_at,
                        source: "notes".into(),
                    });
                }
            }
            Err(error) => tracing::info!(%error, "memory pages not read"),
        }
    }
    out
}

/// Change (`Some(text)`) or forget (`None`) one item. `Ok(false)`: no such
/// item.
pub async fn edit(
    files: &Files,
    brain: Option<&dyn assistant::Brain>,
    id: &str,
    text: Option<&str>,
) -> anyhow::Result<bool> {
    if let Some(slug) = id.strip_prefix("p-").and_then(unhex) {
        let Some(brain) = brain else {
            return Ok(false);
        };
        if !brain.pages().await?.iter().any(|p| p.slug == slug) {
            return Ok(false);
        }
        match text {
            Some(t) => brain.put(slug, t.to_string()).await?,
            None => brain.delete(slug).await?,
        }
        return Ok(true);
    }
    for kind in ["about_you", "note"] {
        let mut entries = files.entries(kind);
        let Some(at) = entries.iter().position(|e| entry_id(kind, e) == id) else {
            continue;
        };
        match text {
            Some(t) => {
                entries[at] = t.trim().replace('§', "");
            }
            None => {
                entries.remove(at);
            }
        }
        files.save(kind, &entries)?;
        return Ok(true);
    }
    Ok(false)
}

/// Forget everything. Returns how many items went.
pub async fn forget_all(
    files: &Files,
    brain: Option<&dyn assistant::Brain>,
) -> anyhow::Result<usize> {
    let mut gone = 0;
    for kind in ["about_you", "note"] {
        let entries = files.entries(kind);
        if !entries.is_empty() {
            gone += entries.len();
            files.save(kind, &[])?;
        }
    }
    if let Some(brain) = brain {
        for item in items(&Files::new(Path::new("/nonexistent")), Some(brain)).await {
            if let Some(slug) = item.id.strip_prefix("p-").and_then(unhex) {
                brain.delete(slug).await?;
                gone += 1;
            }
        }
    }
    Ok(gone)
}

/// The items as one Markdown file.
pub fn export(items: &[Item]) -> String {
    let mut out = String::from("# What your assistant remembers\n");
    for (kind, heading) in [
        ("about_you", "About you"),
        ("note", "Notes"),
        ("page", "Pages"),
    ] {
        let these: Vec<&Item> = items.iter().filter(|i| i.kind == kind).collect();
        if these.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {heading}\n"));
        for item in these {
            if kind == "page" {
                out.push_str(&format!("\n### {}\n\n{}\n", item.title, item.text.trim()));
            } else {
                out.push_str(&format!("\n- {}\n", item.text.trim().replace('\n', "\n  ")));
            }
        }
    }
    out
}

fn no_memory() -> Response {
    assistant::refuse(
        StatusCode::CONFLICT,
        "unsupported",
        "This kind of assistant doesn't keep a memory that can be shown here.",
    )
}

struct Ctx {
    files: Files,
    brain_enabled: bool,
    services: std::sync::Arc<assistant::Services>,
}

impl Ctx {
    fn brain(&self) -> Option<&dyn assistant::Brain> {
        self.services
            .brain
            .as_deref()
            .filter(|_| self.brain_enabled)
    }
}

fn ctx(app: &AppState) -> Option<Ctx> {
    let platform =
        assistant::platform(app).filter(|p| deputyctl::manifest::is_hermes(&p.profile))?;
    Some(Ctx {
        files: Files::new(&platform.data_dir),
        services: assistant::services(&assistant::root_of(app)),
        brain_enabled: true,
    })
}

/// `GET /api/v1/memory`
pub async fn list(State(app): State<AppState>) -> Response {
    let Some(cx) = ctx(&app) else {
        return no_memory();
    };
    let items = items(&cx.files, cx.brain()).await;
    Json(json!({ "items": items })).into_response()
}

#[derive(Deserialize)]
pub struct TextBody {
    text: String,
}

/// `PUT /api/v1/memory/:id`
pub async fn put(
    State(app): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<TextBody>,
) -> Response {
    let Some(cx) = ctx(&app) else {
        return no_memory();
    };
    let text = body.text.trim();
    if text.is_empty() || text.chars().count() > 20_000 {
        return assistant::refuse(
            StatusCode::BAD_REQUEST,
            "invalid",
            "Write something, or choose Forget this.",
        );
    }
    match edit(&cx.files, cx.brain(), &id, Some(text)).await {
        Ok(true) => {
            let all = items(&cx.files, cx.brain()).await;
            // An edited entry has a new id: answer with the item now there.
            let item = all
                .iter()
                .find(|i| i.id == id)
                .or_else(|| all.iter().find(|i| i.text == text));
            Json(json!(item)).into_response()
        }
        Ok(false) => assistant::refuse(StatusCode::NOT_FOUND, "not_found", "That's already gone."),
        Err(error) => assistant::refuse(StatusCode::BAD_GATEWAY, "failed", &format!("{error:#}")),
    }
}

/// `DELETE /api/v1/memory/:id`
pub async fn delete(State(app): State<AppState>, UrlPath(id): UrlPath<String>) -> Response {
    let Some(cx) = ctx(&app) else {
        return no_memory();
    };
    match edit(&cx.files, cx.brain(), &id, None).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => assistant::refuse(StatusCode::NOT_FOUND, "not_found", "That's already gone."),
        Err(error) => assistant::refuse(StatusCode::BAD_GATEWAY, "failed", &format!("{error:#}")),
    }
}

/// `POST /api/v1/memory/forget-all`
pub async fn forget(State(app): State<AppState>) -> Response {
    let Some(cx) = ctx(&app) else {
        return no_memory();
    };
    match forget_all(&cx.files, cx.brain()).await {
        Ok(n) => Json(json!({"forgotten": n})).into_response(),
        Err(error) => assistant::refuse(StatusCode::BAD_GATEWAY, "failed", &format!("{error:#}")),
    }
}

/// `GET /api/v1/memory/export` → a Markdown file.
pub async fn download(State(app): State<AppState>) -> Response {
    let Some(cx) = ctx(&app) else {
        return no_memory();
    };
    let all = items(&cx.files, cx.brain()).await;
    (
        [
            (header::CONTENT_TYPE, "text/markdown; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"what-it-remembers.md\"",
            ),
        ],
        export(&all),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Personality
// ---------------------------------------------------------------------------

pub const PERSONA_START: &str = "<!-- deputyOS: personality (start) -->";
pub const PERSONA_END: &str = "<!-- deputyOS: personality (end) -->";
const IDENTITY: &str = "You are a friendly, helpful personal assistant.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Persona {
    /// `warm`, `direct` or `playful`.
    pub style: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub intro_done: bool,
}

impl Default for Persona {
    fn default() -> Self {
        Self {
            style: "warm".into(),
            notes: String::new(),
            intro_done: false,
        }
    }
}

fn persona_file(p: &Platform) -> PathBuf {
    p.private_dir().join("persona.json")
}

pub fn load_persona(p: &Platform) -> Persona {
    std::fs::read(persona_file(p))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn style_words(style: &str) -> &'static str {
    match style {
        "direct" => {
            "Be straight to the point: short, clear answers, no filler, and the most important \
             thing first."
        }
        "playful" => {
            "Be playful and light-hearted: friendly, upbeat, with a little humour, while still \
             getting things done properly."
        }
        _ => "Be warm and encouraging: friendly, plain words, and patient explanations.",
    }
}

/// The personality section for the instructions.
pub fn persona_block(persona: &Persona) -> String {
    let mut out = format!(
        "{PERSONA_START}\n## Your personality\n\n{}\n",
        style_words(&persona.style)
    );
    let notes = persona
        .notes
        .replace(PERSONA_START, "")
        .replace(PERSONA_END, "")
        .replace("<!--", "")
        .replace("-->", "");
    let notes = notes.trim();
    if !notes.is_empty() {
        out.push_str(&format!(
            "\nHow the owner likes things done (in their words):\n\n{notes}\n"
        ));
    }
    if !persona.intro_done {
        out.push_str(
            "\n## Getting to know each other\n\nThis is the start of your time together. In your \
             first conversation, after helping with whatever they asked, have a short, friendly \
             get-to-know-you: ask their name, who is in their family, and what a usual week \
             looks like for them. Ask one thing at a time. Save what they tell you to your \
             memory about the user (their name first).\n",
        );
    }
    out.push_str(PERSONA_END);
    out.push('\n');
    out
}

/// `text` with the personality section replaced by `block` (or taken out:
/// `None`), at the start.
pub fn with_persona(text: &str, block: Option<&str>, plain_identity: bool) -> String {
    let without = match (text.find(PERSONA_START), text.find(PERSONA_END)) {
        (Some(start), Some(end)) if end > start => {
            let before = text[..start].trim_end_matches('\n');
            let after = text[end + PERSONA_END.len()..].trim_start_matches('\n');
            match (before.is_empty(), after.is_empty()) {
                (true, _) => after.to_string(),
                (false, true) => format!("{before}\n"),
                (false, false) => format!("{before}\n\n{after}"),
            }
        }
        _ => text.to_string(),
    };
    let Some(block) = block else {
        return without;
    };
    let tail = without.trim_start_matches('\n');
    let identity = if plain_identity && tail.trim().is_empty() {
        format!("{IDENTITY}\n\n")
    } else {
        String::new()
    };
    let mut out = String::new();
    out.push_str(&identity);
    out.push_str(block);
    if !tail.trim().is_empty() {
        out.push('\n');
        out.push_str(tail);
    }
    out
}

/// Save the personality and write it into the platform's instructions.
pub fn save_persona(app: &AppState, p: &Platform, persona: &Persona) -> anyhow::Result<()> {
    assistant::write_private(&persona_file(p), &serde_json::to_vec_pretty(persona)?)?;
    let root = assistant::root_of(app);
    let Some(file) = instructions_file(&root, &p.profile, &p.agent_data_dir) else {
        return Ok(());
    };
    let current = std::fs::read_to_string(&file).unwrap_or_default();
    let next = with_persona(
        &current,
        Some(&persona_block(persona)),
        deputyctl::manifest::is_hermes(&p.profile),
    );
    if next != current {
        assistant::write_platform_file(&file, &next, &p.data_dir)?;
    }
    Ok(())
}

/// The platform's instructions file (where the personality goes), when it
/// has one.
pub fn instructions_file(root: &Path, profile: &str, data_dir: &str) -> Option<PathBuf> {
    let data = root.join(data_dir.trim_start_matches('/'));
    match profile {
        "hermes" => Some(data.join("SOUL.md")),
        "openclaw" => Some(data.join("workspace/AGENTS.md")),
        _ => None,
    }
}

/// Once the assistant has saved the owner's name, the get-to-know-you is
/// done. Returns whether it changed.
pub fn check_intro(app: &AppState) -> bool {
    let Some(p) = assistant::platform(app) else {
        return false;
    };
    if !persona_file(&p).exists() {
        return false;
    }
    let mut persona = load_persona(&p);
    if persona.intro_done || !knows_a_name(&Files::new(&p.data_dir)) {
        return false;
    }
    persona.intro_done = true;
    match save_persona(app, &p, &persona) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "personality not updated");
            false
        }
    }
}

/// Whether "about you" holds the owner's name.
pub fn knows_a_name(files: &Files) -> bool {
    files.entries("about_you").iter().any(|e| {
        let lower = e.to_lowercase();
        lower.contains("name")
            || lower.contains("called")
            || lower.starts_with("user is ")
            || lower.starts_with("the user is ")
    })
}

/// `GET /api/v1/persona`
pub async fn get_persona(State(app): State<AppState>) -> Response {
    let Some(p) = assistant::platform(&app) else {
        return no_memory();
    };
    check_intro(&app);
    Json(load_persona(&p)).into_response()
}

#[derive(Deserialize)]
pub struct PersonaBody {
    #[serde(default)]
    style: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    intro_done: Option<bool>,
}

/// `PUT /api/v1/persona`
pub async fn put_persona(State(app): State<AppState>, Json(body): Json<PersonaBody>) -> Response {
    let Some(p) = assistant::platform(&app) else {
        return no_memory();
    };
    let root = assistant::root_of(&app);
    if instructions_file(&root, &p.profile, &p.agent_data_dir).is_none() {
        return assistant::refuse(
            StatusCode::CONFLICT,
            "unsupported",
            "This kind of assistant can't change its personality.",
        );
    }
    let mut persona = load_persona(&p);
    if let Some(style) = body.style {
        if !matches!(style.as_str(), "warm" | "direct" | "playful") {
            return assistant::refuse(
                StatusCode::BAD_REQUEST,
                "invalid",
                "Choose warm, straight to the point or playful.",
            );
        }
        persona.style = style;
    }
    if let Some(notes) = body.notes {
        persona.notes = notes.trim().chars().take(2000).collect();
    }
    if let Some(done) = body.intro_done {
        persona.intro_done = done;
    }
    match save_persona(&app, &p, &persona) {
        Ok(()) => {
            // Hermes' SOUL.md may have just been written: GBrain's
            // instructions can go in now.
            crate::setup::after_platform_configured(&app);
            Json(json!(persona)).into_response()
        }
        Err(error) => assistant::refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed",
            &format!("{error:#}"),
        ),
    }
}

/// The value as JSON (tests).
pub fn to_value(items: &[Item]) -> Value {
    json!(items)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::outbound::BoxFuture;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeBrain {
        pages: Mutex<Vec<assistant::Page>>,
    }

    impl assistant::Brain for FakeBrain {
        fn pages(&self) -> BoxFuture<'_, anyhow::Result<Vec<assistant::Page>>> {
            let pages = self.pages.lock().unwrap().clone();
            Box::pin(async move { Ok(pages) })
        }
        fn put(&self, slug: String, text: String) -> BoxFuture<'_, anyhow::Result<()>> {
            for p in self.pages.lock().unwrap().iter_mut() {
                if p.slug == slug {
                    p.text = text.clone();
                }
            }
            Box::pin(async { Ok(()) })
        }
        fn delete(&self, slug: String) -> BoxFuture<'_, anyhow::Result<()>> {
            self.pages.lock().unwrap().retain(|p| p.slug != slug);
            Box::pin(async { Ok(()) })
        }
    }

    fn page(slug: &str, text: &str) -> assistant::Page {
        assistant::Page {
            slug: slug.into(),
            title: slug.into(),
            text: text.into(),
            updated_at: None,
        }
    }

    #[tokio::test]
    async fn the_owner_reads_edits_and_forgets_what_it_remembers() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path());
        std::fs::create_dir_all(&files.dir).unwrap();
        std::fs::write(files.dir.join("USER.md"), "Name is Sam.\n§\nWorks nights.").unwrap();
        std::fs::write(files.dir.join("MEMORY.md"), "Prefers mornings for calls.").unwrap();
        let brain = FakeBrain::default();
        brain
            .pages
            .lock()
            .unwrap()
            .extend([page("trips/lisbon", "Lisbon in May")]);

        let all = items(&files, Some(&brain)).await;
        let texts: Vec<&str> = all.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Name is Sam.",
                "Works nights.",
                "Prefers mornings for calls.",
                "Lisbon in May"
            ]
        );
        assert_eq!(all[0].kind, "about_you");
        assert_eq!(all[2].kind, "note");
        assert_eq!(all[3].source, "notes");

        // Edited in place.
        assert!(edit(&files, Some(&brain), &all[1].id, Some("Works days."))
            .await
            .unwrap());
        let raw = std::fs::read_to_string(files.dir.join("USER.md")).unwrap();
        assert_eq!(
            raw, "Name is Sam.\n§\nWorks days.",
            "Hermes' separator kept"
        );
        assert!(!edit(&files, Some(&brain), "u-nope", None).await.unwrap());

        // A GBrain page.
        assert!(edit(&files, Some(&brain), &all[3].id, None).await.unwrap());
        assert!(brain.pages.lock().unwrap().is_empty());

        let file = export(&items(&files, Some(&brain)).await);
        assert!(file.starts_with("# What your assistant remembers"));
        assert!(file.contains("## About you\n\n- Name is Sam."));

        assert_eq!(forget_all(&files, Some(&brain)).await.unwrap(), 3);
        assert!(items(&files, Some(&brain)).await.is_empty());
    }

    #[test]
    fn the_personality_replaces_itself() {
        let persona = Persona {
            style: "playful".into(),
            notes: "Call me Sam. <!-- sneaky -->".into(),
            intro_done: false,
        };
        let block = persona_block(&persona);
        assert!(block.contains("playful"));
        assert!(block.contains("Call me Sam."));
        assert!(!block.contains("sneaky -->"));
        assert!(block.contains("get-to-know-you"));

        // A fresh Hermes persona: a plain identity, then the section.
        let fresh = with_persona("", Some(&block), true);
        assert!(fresh.starts_with(IDENTITY));
        // Their own words stay after it.
        let own = with_persona("You are Robin.\n", Some(&block), true);
        assert!(own.starts_with(PERSONA_START));
        assert!(own.ends_with("You are Robin.\n"));
        // Replaced, not repeated.
        let done = persona_block(&Persona {
            intro_done: true,
            ..persona.clone()
        });
        let again = with_persona(&own, Some(&done), true);
        assert_eq!(again.matches(PERSONA_START).count(), 1);
        assert!(!again.contains("get-to-know-you"));
        assert_eq!(with_persona(&again, None, true), "You are Robin.\n");
    }

    #[test]
    fn the_intro_is_done_once_a_name_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path());
        assert!(!knows_a_name(&files));
        std::fs::create_dir_all(&files.dir).unwrap();
        std::fs::write(files.dir.join("USER.md"), "Likes tea.").unwrap();
        assert!(!knows_a_name(&files));
        std::fs::write(files.dir.join("USER.md"), "User's name is Priya.").unwrap();
        assert!(knows_a_name(&files));
    }

    #[test]
    fn ids_round_trip() {
        assert_eq!(unhex(&hex("trips/lisbon")).unwrap(), "trips/lisbon");
        assert!(unhex("zz").is_none());
    }
}
