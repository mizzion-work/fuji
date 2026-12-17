//! Signed-commit badges (Settings ▸ Git ▸ Verify commit signatures).
//!
//! Verification runs `gpg` / `ssh-keygen` / `gpgsm` through git, so it is
//! off by default, runs on the background executor and only for commits on
//! screen ([`SigCache`]). Every badge pairs its colour with a glyph and a
//! word (✓ GPG, ! SSH, ✗ X.509, ? GPG) so red and green never carry the
//! meaning alone.

use std::collections::{HashMap, HashSet};

use git_core::Oid;
use git_core::signature::{Level, Signature};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Div, Hsla, ParentElement as _, SharedString, Styled as _, div, px};

use crate::theme;

/// Is verification turned on in Settings?
pub fn enabled(cx: &App) -> bool {
    crate::state::ui_prefs(cx).graph.verify_signatures
}

pub fn glyph(level: Level) -> &'static str {
    match level {
        Level::Verified => "✓",
        Level::Warning => "!",
        Level::Bad => "✗",
        Level::Unknown => "?",
    }
}

/// Verified: accent blue. Warning: gold. Bad: magenta. Unknown: muted.
pub fn color(level: Level, cx: &App) -> Hsla {
    match level {
        Level::Verified => theme::accent(cx),
        Level::Warning => theme::modified(cx),
        Level::Bad => theme::conflict(cx),
        Level::Unknown => cx.theme().muted_foreground,
    }
}

/// Short word for the level, read by screen readers and shown in details.
pub fn level_word(level: Level) -> &'static str {
    match level {
        Level::Verified => "Verified",
        Level::Warning => "Unverified",
        Level::Bad => "Bad",
        Level::Unknown => "Unchecked",
    }
}

/// "✓ GPG": the graph's badge text.
pub fn badge_text(sig: &Signature) -> String {
    format!("{} {}", glyph(sig.level()), sig.kind.label())
}

/// A small outlined chip. Bad signatures get a dashed border on top of the
/// ✗, so shape tells them apart too.
pub fn badge(sig: &Signature, cx: &App) -> Div {
    let level = sig.level();
    let c = color(level, cx);
    let chip = div()
        .flex_none()
        .px_1()
        .rounded(theme::CHIP_RADIUS)
        .border_1()
        .border_color(c.opacity(0.75))
        .text_xs()
        .text_color(c)
        .line_height(px(14.))
        .child(SharedString::from(badge_text(sig)));
    match level {
        Level::Bad => chip.border_dashed().font_weight(gpui_kit::FontWeight::BOLD),
        Level::Verified => chip.bg(c.opacity(0.10)),
        _ => chip,
    }
}

/// Signatures of commits seen so far, keyed by commit. `None`: unsigned.
#[derive(Default)]
pub struct SigCache {
    known: HashMap<Oid, Option<Signature>>,
    /// Being verified now.
    pending: HashSet<Oid>,
    /// A batch is running (one at a time).
    busy: bool,
}

impl SigCache {
    pub fn get(&self, oid: &Oid) -> Option<&Signature> {
        self.known.get(oid).and_then(Option::as_ref)
    }

    pub fn clear(&mut self) {
        self.known.clear();
        self.pending.clear();
    }

    /// Takes the commits in `oids` that still need checking and marks them
    /// pending. Empty while a batch is running: the caller asks again when
    /// it re-renders after the batch.
    pub fn take_wanted<'a>(&mut self, oids: impl IntoIterator<Item = &'a Oid>) -> Vec<Oid> {
        if self.busy {
            return Vec::new();
        }
        let wanted: Vec<Oid> = oids
            .into_iter()
            .filter(|o| !self.known.contains_key(*o) && !self.pending.contains(*o))
            .cloned()
            .collect();
        if !wanted.is_empty() {
            self.busy = true;
            self.pending.extend(wanted.iter().cloned());
        }
        wanted
    }

    /// Stores a batch's result. On error the commits are recorded as
    /// unsigned so they are not retried on every frame.
    pub fn finish(&mut self, asked: Vec<Oid>, result: Option<HashMap<Oid, Signature>>) {
        self.busy = false;
        let mut found = result.unwrap_or_default();
        for oid in asked {
            self.pending.remove(&oid);
            let sig = found.remove(&oid);
            self.known.insert(oid, sig);
        }
    }
}

/// Verifies `oids` off the UI thread.
pub fn verify_batch(repo: git_core::Repo, oids: Vec<Oid>) -> Option<HashMap<Oid, Signature>> {
    match git_core::signature::verify(&repo, &oids) {
        Ok(map) => Some(map),
        Err(e) => {
            eprintln!("fuji: signature check failed: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::signature::{SigKind, Verdict};

    fn sig(verdict: Verdict) -> Signature {
        Signature {
            kind: SigKind::Ssh,
            verdict,
            signer: String::new(),
            key: String::new(),
            fingerprint: String::new(),
            trust: String::new(),
            reason: None,
            raw: None,
        }
    }

    #[test]
    fn badges_carry_glyph_and_kind() {
        assert_eq!(badge_text(&sig(Verdict::Good)), "✓ SSH");
        assert_eq!(badge_text(&sig(Verdict::Untrusted)), "! SSH");
        assert_eq!(badge_text(&sig(Verdict::Bad)), "✗ SSH");
        assert_eq!(badge_text(&sig(Verdict::CannotCheck)), "? SSH");
    }

    #[test]
    fn cache_batches_one_at_a_time() {
        let a = Oid("a".into());
        let b = Oid("b".into());
        let mut c = SigCache::default();
        assert_eq!(c.take_wanted([&a, &b]), vec![a.clone(), b.clone()]);
        // Busy: nothing more until the batch ends.
        assert!(c.take_wanted([&a]).is_empty());
        let mut found = HashMap::new();
        found.insert(a.clone(), sig(Verdict::Good));
        c.finish(vec![a.clone(), b.clone()], Some(found));
        assert!(c.get(&a).is_some());
        assert!(c.get(&b).is_none());
        // Both known now: nothing to ask.
        assert!(c.take_wanted([&a, &b]).is_empty());
        c.clear();
        assert_eq!(c.take_wanted([&b]), vec![b]);
    }
}
