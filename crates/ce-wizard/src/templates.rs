// SPDX-License-Identifier: Apache-2.0
//! Tiny HTML rendering for the wizard.
//!
//! We deliberately avoid a templating engine (askama/tera/etc.) to keep the
//! binary small and the build cheap. The wizard has six pages, each is a
//! single-purpose form, and the markup is hand-written. Every dynamic value
//! goes through [`escape`] before interpolation.
//!
//! The CSS lives at `static/style.css` and is `include_str!`d into the
//! binary so we ship one file with no filesystem dependency for assets.

use deputyctl::limits::Limits;

use crate::chat::ChatTurn;
use crate::state::{WizardState, TOTAL_STEPS};

pub const STYLE_CSS: &str = include_str!("../static/style.css");

/// A plain page in the visitor's language and theme.
pub fn simple_page_for(display: &crate::i18n::Display, title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html><html lang="{lang}" dir="{dir}"{theme}><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title} — deputyOS</title><link rel="stylesheet" href="/static/style.css"></head><body><header class="bar"><h1>{header}</h1></header><main class="simple-layout"><section class="content"><h2>{title}</h2>{body}</section></main></body></html>"#,
        lang = display.lang,
        dir = if display.rtl() { "rtl" } else { "ltr" },
        theme = display
            .theme
            .map(|t| format!(" data-theme=\"{t}\""))
            .unwrap_or_default(),
        header = escape(&display.t("page.yourAgent", &[])),
        title = escape(title)
    )
}

/// Plain agent pages have no VM specifications or numbered setup steps.
pub fn simple_page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title} — deputyOS</title><link rel="stylesheet" href="/static/style.css"></head><body><header class="bar"><h1>Your agent</h1></header><main class="simple-layout"><section class="content"><h2>{title}</h2>{body}</section></main></body></html>"#,
        title = escape(title)
    )
}

/// HTML-escape a user-controlled string for safe interpolation in attributes
/// or text content.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// Render a complete page using the layout. `body` is the inner HTML.
pub fn page(state: &WizardState, limits: Option<&Limits>, title: &str, body: &str) -> String {
    let total = TOTAL_STEPS;
    let progress_pct = (state.step.index() as f64 / total as f64 * 100.0).round() as u32;
    let limits_panel = limits.map(render_limits_panel).unwrap_or_default();
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{title} — deputyOS wizard</title>
  <link rel="stylesheet" href="/static/style.css">
</head>
<body>
  <header class="bar">
    <h1>deputyOS first-boot wizard</h1>
    <div class="progress" aria-label="Progress: step {step} of {total}">
      <div class="progress-bar" style="width: {pct}%"></div>
      <span>Step {step} of {total}</span>
    </div>
  </header>
  <main class="layout">
    <section id="main" class="content">
      <h2>{title}</h2>
      {body}
    </section>
    <aside class="sidebar">
      <h3>Your device</h3>
      {limits_panel}
    </aside>
  </main>
</body>
</html>
"#,
        title = escape(title),
        step = state.step.index(),
        pct = progress_pct,
    )
}

/// Render the "your device" sidebar from limits.json.
fn render_limits_panel(l: &Limits) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "<dl><dt>target</dt><dd>{}</dd><dt>tier</dt><dd>{}</dd><dt>RAM</dt><dd>{} MB</dd></dl>",
        escape(&l.target),
        escape(&l.tier),
        l.ram_mb
    ));
    if !l.limitations.is_empty() {
        s.push_str("<h4>Active limitations</h4><ul>");
        for lim in &l.limitations {
            s.push_str(&format!(
                "<li><strong>{}</strong>: {}<br><em>Unblock:</em> {}</li>",
                escape(&lim.id),
                escape(&lim.reason),
                escape(&lim.unblock),
            ));
        }
        s.push_str("</ul>");
    }
    if !l.capabilities.channels_disabled_by_ram.is_empty() {
        s.push_str("<p class=\"warn\">Channels disabled by RAM tier: ");
        s.push_str(&escape(&l.capabilities.channels_disabled_by_ram.join(", ")));
        s.push_str("</p>");
    }
    s
}

/// Step 1: hostname + timezone form.
pub fn step_system(state: &WizardState, limits: Option<&Limits>, error: Option<&str>) -> String {
    let hostname = state.answers.hostname.as_deref().unwrap_or("deputyos");
    let timezone = state.answers.timezone.as_deref().unwrap_or("UTC");
    let err = render_error(error);
    let body = format!(
        r#"<p>Pick a hostname and timezone for this device. You can change either later.</p>
{err}
<form method="post" action="/wizard/system">
  <label>Hostname
    <input name="hostname" value="{hn}" required pattern="[a-z0-9-]+" maxlength="63">
  </label>
  <label>Timezone (IANA, e.g. <code>America/Los_Angeles</code>, <code>Europe/Berlin</code>)
    <input name="timezone" value="{tz}" required>
  </label>
  <div class="actions">
    <button type="submit">Next →</button>
  </div>
</form>"#,
        hn = escape(hostname),
        tz = escape(timezone),
    );
    page(state, limits, "1. System", &body)
}

/// Step 2: profile picker.
pub fn step_profile(
    state: &WizardState,
    limits: Option<&Limits>,
    profiles: &[ProfileChoice],
    error: Option<&str>,
) -> String {
    let err = render_error(error);
    let device_ram = limits.map(|l| l.ram_mb).unwrap_or(0);
    let mut options = String::new();
    for p in profiles {
        let too_low = device_ram > 0 && p.min_ram_mb > device_ram;
        let warn = if too_low {
            format!(
                " <span class=\"warn\">(needs {} MB; device has {} MB — will warn but still allow)</span>",
                p.min_ram_mb, device_ram
            )
        } else {
            String::new()
        };
        let is_selected = state.answers.profile.as_deref() == Some(&p.id)
            || (state.answers.profile.is_none() && p.id == "openclaw");
        let checked = if is_selected { " checked" } else { "" };
        options.push_str(&format!(
            r#"<label class="choice"><input type="radio" name="profile" value="{id}"{checked} required>
              <strong>{name}</strong>{ver}{warn}</label>"#,
            id = escape(&p.id),
            name = escape(&p.display_name),
            ver = p
                .version
                .as_deref()
                .map(|v| format!(" <code>{}</code>", escape(v)))
                .unwrap_or_default(),
        ));
    }
    let body = format!(
        r#"<p>Pick the agent profile to run. Profiles are pre-installed; switching is reversible.</p>
{err}
<form method="post" action="/wizard/profile">
  {options}
  <div class="actions">
    <a class="back" href="/wizard/system">← Back</a>
    <button type="submit">Next →</button>
  </div>
</form>"#
    );
    page(state, limits, "2. Profile", &body)
}

#[derive(Debug, Clone)]
pub struct ProfileChoice {
    pub id: String,
    pub display_name: String,
    pub version: Option<String>,
    pub min_ram_mb: u32,
}

/// Step 3: provider picker + API key.
pub fn step_provider(
    state: &WizardState,
    limits: Option<&Limits>,
    providers: &[ProviderChoice],
    error: Option<&str>,
) -> String {
    let err = render_error(error);
    let mut options = String::new();
    for p in providers {
        let is_selected = state.answers.provider.as_deref() == Some(&p.id)
            || (state.answers.provider.is_none() && p.default);
        let checked = if is_selected { " checked" } else { "" };
        let key_cell = if p.key_env_var.is_empty() {
            String::new()
        } else {
            format!("<code>{}</code><br>", escape(&p.key_env_var))
        };
        let hint = if p.key_format.is_empty() {
            "no API key"
        } else {
            &p.key_format
        };
        options.push_str(&format!(
            r#"<label class="choice"><input type="radio" name="provider" value="{id}"{checked} required>
              <strong>{name}</strong> {key}<small>{hint}</small></label>"#,
            id = escape(&p.id),
            name = escape(&p.display_name),
            key = key_cell,
            hint = escape(hint),
        ));
    }
    let intro = r#"<p>Pick a model provider. Your API key is written to
<code>/etc/deputyos/secrets.env</code> (mode 0600) and is sent only to that
provider. We do a single round-trip request to the provider's
<code>/models</code> endpoint to confirm the key works before persisting it.
Tick <em>Skip validation</em> if you're on a restricted network. To use a
model on this computer instead (Ollama, LM Studio, llama.cpp), use
<a href="/setup">Set up AI</a>.</p>"#;
    let key_field = r#"<label>API key
    <input name="api_key" type="password" required>
  </label>
  <label class="choice">
    <input type="checkbox" name="skip_validation" value="1">
    Skip validation (don't try to reach the provider — useful on offline / firewalled networks).
  </label>"#;
    let body = format!(
        r#"{intro}
{err}
<form method="post" action="/wizard/provider" autocomplete="off">
  {options}
  {key_field}
  <div class="actions">
    <a class="back" href="/wizard/profile">← Back</a>
    <button type="submit">Next →</button>
  </div>
</form>"#
    );
    page(state, limits, "3. Model provider", &body)
}

#[derive(Debug, Clone)]
pub struct ProviderChoice {
    pub id: String,
    pub display_name: String,
    pub key_env_var: String,
    pub key_format: String,
    /// Pre-select this choice when no provider has been chosen yet
    /// (`openrouter`).
    pub default: bool,
}

/// Step 4: channel checklist (with limits-driven disabling).
pub fn step_channels(
    state: &WizardState,
    limits: Option<&Limits>,
    supported: &[String],
    disabled: &[String],
    error: Option<&str>,
) -> String {
    let err = render_error(error);
    let selected: std::collections::BTreeSet<&String> = state.answers.channels.iter().collect();
    let mut options = String::new();
    for ch in supported {
        let is_disabled = disabled.contains(ch);
        let checked = if selected.contains(ch) {
            " checked"
        } else {
            ""
        };
        let disabled_attr = if is_disabled { " disabled" } else { "" };
        let suffix = if is_disabled {
            " <span class=\"warn\">(disabled — RAM tier too low for current limits)</span>"
        } else {
            ""
        };
        options.push_str(&format!(
            r#"<label class="choice"><input type="checkbox" name="channels" value="{ch}"{checked}{disabled_attr}>
              <code>{ch}</code>{suffix}</label>"#,
            ch = escape(ch),
        ));
    }
    let body = format!(
        r#"<p>Pick the chat channels to enable. Channels disabled by your RAM tier
are greyed out; selecting them anyway will be rejected with a one-line reason.</p>
{err}
<form method="post" action="/wizard/channels">
  {options}
  <div class="actions">
    <a class="back" href="/wizard/provider">← Back</a>
    <button type="submit">Next →</button>
  </div>
</form>"#
    );
    page(state, limits, "4. Channels", &body)
}

/// Step 5: Network egress policy (M5.5). `hint_mode` is the profile's
/// recommended default (pre-selected radio); `hint_hosts` are suggested
/// allow-list hosts shown as a hint (the live list is seeded from
/// network-defaults.json when the operator picks whitelist).
pub fn step_egress(
    state: &WizardState,
    limits: Option<&Limits>,
    hint_mode: &str,
    hint_hosts: &[String],
) -> String {
    let radio = |value: &str, label: &str| {
        let checked = if value == hint_mode { "checked" } else { "" };
        format!(
            r#"<label><input type="radio" name="egress_mode" value="{value}" {checked} />{label}</label><br/><br/>"#,
        )
    };
    let hosts_hint = if hint_hosts.is_empty() {
        String::new()
    } else {
        format!(
            r#"<p class="hint">Suggested allow-hosts for this profile: <code>{}</code> (seeded automatically on whitelist).</p>"#,
            hint_hosts.join(", ")
        )
    };
    let body = format!(
        r#"<p>Choose how this device reaches the internet.</p>
        <form method="post">
        {open}
        {whitelist}
        {airgap}
        {hosts_hint}
        <p class="hint">You can change this later with <code>deputyctl network</code>.</p>
        <button type="submit">Continue &rarr;</button>
        </form>"#,
        open = radio(
            "open",
            "<strong>Open (recommended)</strong> — unrestricted outbound access. ufw still protects inbound ports."
        ),
        whitelist = radio(
            "whitelist",
            "<strong>Whitelist</strong> — only allow-listed hosts (seeded from your profile). All other outbound traffic is blocked by nftables."
        ),
        airgap = radio(
            "airgap",
            "<strong>Airgap</strong> — local network only (RFC1918 + mDNS), which includes a model served on this computer. No internet access."
        ),
        hosts_hint = hosts_hint,
    );
    page(state, limits, "5. Egress", &body)
}

/// Step 6: SSH allowlist.
pub fn step_ssh(state: &WizardState, limits: Option<&Limits>, error: Option<&str>) -> String {
    let err = render_error(error);
    let existing = state.answers.ssh_keys.join("\n");
    let body = format!(
        r#"<p>Paste one or more SSH public keys, one per line. SSH on this device is
key-only — no password auth. You can edit this list later via
<code>~agent/.ssh/authorized_keys</code>.</p>
{err}
<form method="post" action="/wizard/ssh">
  <label>Public keys
    <textarea name="ssh_keys" rows="5" required>{val}</textarea>
  </label>
  <div class="actions">
    <a class="back" href="/wizard/channels">← Back</a>
    <button type="submit">Next →</button>
  </div>
</form>"#,
        val = escape(&existing)
    );
    page(state, limits, "6. SSH allowlist", &body)
}

/// Drives step (M3.5, hybrid). Surfaces detected/configured mounts and the
/// active profile's suggested paths, links to the standalone `/mounts` page
/// for add/revoke, and asks the user to acknowledge before moving on. It does
/// NOT mutate policy in the step machine — mounts are live-mutable, not a
/// one-shot wizard choice — so this step only flips `drives_acknowledged`.
pub fn step_drives(
    state: &WizardState,
    limits: Option<&Limits>,
    entries: &[deputyctl::mounts::ListEntry],
    suggested: &[String],
    default_mode: &str,
    error: Option<&str>,
) -> String {
    let err = render_error(error);
    let rows = if entries.is_empty() {
        r#"<tr><td colspan="5" class="muted">No mounts configured yet — that's fine, you can add them any time from /mounts.</td></tr>"#
            .to_string()
    } else {
        entries
            .iter()
            .map(|e| {
                format!(
                    r#"<tr>
<td><code>{kind}</code></td>
<td><code>{id}</code></td>
<td><code>{guest}</code></td>
<td>{mode}</td>
<td><code>{source}</code></td>
</tr>"#,
                    kind = escape(&e.kind),
                    id = escape(&e.id),
                    guest = escape(&e.guest_path),
                    mode = escape(&e.mode),
                    source = escape(&e.source),
                )
            })
            .collect::<String>()
    };
    let suggested_html = if suggested.is_empty() {
        r#"<p class="muted">This profile suggests no specific paths. Mount whatever you like under <code>/mnt/deputyos/</code>.</p>"#
            .to_string()
    } else {
        let items = suggested
            .iter()
            .map(|p| format!("<li><code>{}</code></li>", escape(p)))
            .collect::<String>();
        format!(
            r#"<p>This profile suggests sharing (default mode <code>{mode}</code>):</p>
<ul class="suggested">{items}</ul>"#,
            mode = escape(default_mode),
            items = items,
        )
    };
    let body = format!(
        r#"<p>Where can the agent see your files? Every mount must live under
<code>/mnt/deputyos/</code> so AppArmor can confine it per profile. Removable
USB drives are auto-mounted read-only with <code>nosuid,nodev,noexec</code>;
encrypted (LUKS) devices are refused. Network shares (SMB/NFS) keep their
credentials in <code>/etc/deputyos/secrets.env</code> — never in the policy
file.</p>
{err}
{suggested_html}
<h3>Configured mounts</h3>
<table>
<thead><tr><th>Kind</th><th>Id</th><th>Guest path</th><th>Mode</th><th>Source</th></tr></thead>
<tbody>
{rows}
</tbody>
</table>
<p>To add a host folder or an SMB/NFS share, or to revoke one, open
<a href="/mounts"><strong>the mounts page</strong></a> — it stays available
after the wizard finishes, so you can plug drives in any time.</p>
<form method="post" action="/wizard/drives" autocomplete="off">
  <div class="actions">
    <a class="back" href="/wizard/ssh">← Back</a>
    <button type="submit">Continue →</button>
  </div>
</form>"#,
        err = err,
        suggested_html = suggested_html,
        rows = rows,
    );
    page(state, limits, "7. Drives", &body)
}

/// Final step: review + apply.
pub fn step_review(state: &WizardState, limits: Option<&Limits>) -> String {
    let a = &state.answers;
    let channels = if a.channels.is_empty() {
        "(none)".to_string()
    } else {
        a.channels.join(", ")
    };
    let ssh_count = a.ssh_keys.len();
    let egress = a.egress_mode.as_deref().unwrap_or("open");
    let body = format!(
        r#"<p>Review your answers. Clicking <strong>Apply</strong> writes to
<code>/etc/deputyos/</code>, configures ufw, and starts the profile.</p>
<dl class="review">
  <dt>Hostname</dt><dd>{hn}</dd>
  <dt>Timezone</dt><dd>{tz}</dd>
  <dt>Profile</dt><dd>{prof}</dd>
  <dt>Provider</dt><dd>{prov}</dd>
  <dt>Channels</dt><dd>{ch}</dd>
  <dt>SSH keys</dt><dd>{ssh} key(s)</dd>
  <dt>Network</dt><dd>{egress}</dd>
</dl>
<form method="post" action="/wizard/review/apply">
  <div class="actions">
    <a class="back" href="/wizard/drives">← Back</a>
    <button type="submit" class="apply">Apply</button>
  </div>
</form>"#,
        hn = escape(a.hostname.as_deref().unwrap_or("(unset)")),
        tz = escape(a.timezone.as_deref().unwrap_or("(unset)")),
        prof = escape(a.profile.as_deref().unwrap_or("(unset)")),
        prov = escape(a.provider.as_deref().unwrap_or("(unset)")),
        ch = escape(&channels),
        ssh = ssh_count,
        egress = escape(egress),
    );
    page(state, limits, "Review", &body)
}

/// Render the chat page.
pub fn page_chat(state: &WizardState, limits: Option<&Limits>, history: &[ChatTurn]) -> String {
    if state.answers.guided_setup {
        let messages = render_chat_messages(history);
        return simple_page(
            "What would you like to do?",
            &format!(
                r##"<p>Your agent is ready. Describe what you need in your own words.</p>
<div id="messages" class="chat-history" aria-live="polite">{messages}</div>
<form id="chat-form" method="post" action="/chat/message" autocomplete="off"><label>Your message<textarea name="message" rows="3" required maxlength="32000"></textarea></label><button type="submit" id="send">Send</button><p id="chat-status" class="status-line" role="status"></p></form>
<script>document.getElementById('chat-form').addEventListener('submit', async function(event) {{ event.preventDefault(); const button = document.getElementById('send'); const status = document.getElementById('chat-status'); button.disabled = true; button.setAttribute('aria-busy', 'true'); status.classList.add('working'); status.innerHTML = '<span class="spinner" aria-hidden="true"></span>Your agent is working…'; try {{ const response = await fetch('/chat/message', {{method: 'POST', body: new URLSearchParams(new FormData(this))}}); if (!response.ok) throw new Error(); document.getElementById('messages').innerHTML = await response.text(); this.reset(); status.textContent = ''; }} catch (_) {{ status.textContent = 'We couldn’t reach your agent. Choose Reconnect and try again.'; }} finally {{ button.disabled = false; button.removeAttribute('aria-busy'); status.classList.remove('working'); }} }});</script>"##
            ),
        );
    }
    let mut hist = String::new();
    for turn in history {
        hist.push_str(&render_turn(turn));
    }
    let body = format!(
        r##"<p>Talk to the active agent here. Messages are stored locally in
<code>chat-history.jsonl</code> under the profile's data dir. This is a
fallback for the period before you wire up Telegram/Slack/etc. from
<a href="/wizard/channels">/wizard/channels</a>.</p>
<div id="messages" class="chat-history">
  {hist}
</div>
<form method="post" action="/chat/message" autocomplete="off">
  <label>Your message
    <textarea name="message" rows="3" required></textarea>
  </label>
  <div class="actions">
    <button type="submit">Send</button>
  </div>
</form>"##
    );
    page(state, limits, "Chat", &body)
}

/// Standalone /mounts page. Lives outside the linear step machine so the
/// wizard renders a non-step shell. M3.5.
pub fn page_mounts(
    limits: Option<&Limits>,
    entries: &[deputyctl::mounts::ListEntry],
    flash: Option<&str>,
) -> String {
    let flash_html = flash
        .map(|f| format!(r#"<div class="banner">{}</div>"#, escape(f)))
        .unwrap_or_default();

    let rows = if entries.is_empty() {
        r#"<tr><td colspan="6" class="muted">No mounts configured yet.</td></tr>"#.to_string()
    } else {
        entries
            .iter()
            .map(|e| {
                format!(
                    r#"<tr>
<td><code>{kind}</code></td>
<td><code>{id}</code></td>
<td><code>{guest}</code></td>
<td>{mode}</td>
<td><code>{source}</code></td>
<td>
<form method="post" action="/mounts/remove">
<input type="hidden" name="id" value="{id_attr}">
<button type="submit" class="danger">Revoke</button>
</form>
</td>
</tr>"#,
                    kind = escape(&e.kind),
                    id = escape(&e.id),
                    guest = escape(&e.guest_path),
                    mode = escape(&e.mode),
                    source = escape(&e.source),
                    id_attr = escape(&e.id),
                )
            })
            .collect::<String>()
    };

    let body = format!(
        r##"{flash}
<p>Drives + shares the agent can see. Every mount must live under
<code>/mnt/deputyos/</code> so AppArmor's per-profile rules can confine it.
Network shares store credentials in <code>/etc/deputyos/secrets.env</code>; the
policy file never sees them.</p>

<h3>Configured mounts</h3>
<table>
<thead><tr><th>Kind</th><th>Id</th><th>Guest path</th><th>Mode</th><th>Source</th><th></th></tr></thead>
<tbody>
{rows}
</tbody>
</table>

<h3>Add a host-FS share</h3>
<form method="post" action="/mounts" class="stacked">
<label>Id <input name="id" required pattern="[a-zA-Z0-9_-]+" placeholder="documents"></label>
<label>Host path <input name="host_path" required placeholder="/home/me/Documents"></label>
<label>Guest path <input name="guest_path" required pattern="/mnt/deputyos/.*" placeholder="/mnt/deputyos/documents"></label>
<label>Mode
<select name="mode">
<option value="ro" selected>read-only</option>
<option value="rw">read-write</option>
</select>
</label>
<div class="actions"><button type="submit">Add mount</button></div>
</form>

<h3>Add a network share (SMB / NFS) — advanced</h3>
<p><small>For SMB/CIFS, put the credentials in <code>/etc/deputyos/secrets.env</code> as
<code>&lt;KEY&gt;=username:password</code> (or <code>username</code> + <code>password</code> lines) and
name that key below. NFS usually needs no credentials. The policy file never
stores secrets.</small></p>
<form method="post" action="/mounts/network-add" class="stacked">
<label>Id <input name="id" required pattern="[a-zA-Z0-9_-]+" placeholder="nas-photos"></label>
<label>Kind
<select name="kind">
<option value="cifs">SMB / CIFS</option>
<option value="nfs">NFS</option>
</select>
</label>
<label>Source <input name="source" required placeholder="//nas.lan/photos (SMB) or nas.lan:/srv/photos (NFS)"></label>
<label>Guest path <input name="guest_path" required pattern="/mnt/deputyos/.*" placeholder="/mnt/deputyos/nas-photos"></label>
<label>Mode
<select name="mode">
<option value="ro" selected>read-only</option>
<option value="rw">read-write</option>
</select>
</label>
<label>Credentials env key (SMB only; optional) <input name="credentials_env" placeholder="NAS_PHOTOS_CREDS"></label>
<div class="actions"><button type="submit">Add network share</button></div>
</form>"##,
        flash = flash_html,
        rows = rows,
    );
    // Reuse page chrome but synthesise a minimal WizardState so the layout
    // doesn't leak step-progression UI into a non-step page.
    let dummy_state = WizardState::default();
    page(&dummy_state, limits, "Mounts", &body)
}

pub fn render_chat_messages(history: &[ChatTurn]) -> String {
    let mut s = String::new();
    for turn in history {
        s.push_str(&render_turn(turn));
    }
    s
}

fn render_turn(turn: &ChatTurn) -> String {
    let role_class = match turn.role.as_str() {
        "user" => "turn-user",
        "assistant" => "turn-assistant",
        _ => "turn-system",
    };
    format!(
        r#"<div class="turn {cls}"><strong>{role}:</strong> {content}</div>"#,
        cls = role_class,
        role = escape(&turn.role),
        content = escape(&turn.content),
    )
}

/// Done page.
pub fn page_done(state: &WizardState, limits: Option<&Limits>, mode: &str) -> String {
    let body = format!(
        r#"<p class="success">Setup complete ({mode} mode).</p>
<ul>
  <li>Open the chat UI at <a href="/chat">/chat</a> <em>(M3-rest stub)</em>.</li>
  <li>Inspect the running profile: <code>deputyctl status</code></li>
  <li>Re-run the device report: <code>deputyctl doctor</code></li>
</ul>
<p>You can close this tab.</p>"#
    );
    page(state, limits, "All set", &body)
}

/// Inline error block.
fn render_error(error: Option<&str>) -> String {
    match error {
        Some(e) => format!(r#"<p class="error">{}</p>"#, escape(e)),
        None => String::new(),
    }
}

/// Plain 401 page.
pub fn page_unauthorized() -> String {
    r#"<!doctype html><html><head><meta charset="utf-8"><title>401</title></head>
<body><h1>401 Unauthorized</h1>
<p>This wizard is gated by a single-use token. Re-launch <code>deputyctl init</code> on the device to get a fresh URL.</p>
</body></html>"#
        .into()
}
