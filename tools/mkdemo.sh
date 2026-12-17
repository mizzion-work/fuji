#!/bin/bash
# Build a realistic demo repo at $1 (default /tmp/demo): remote, branches, tags,
# stash, worktree, staged + unstaged + untracked changes.
set -e
D=${1:-/tmp/demo}; rm -rf "$D" "$D-remote.git" "$D-feature-wt"
export GIT_AUTHOR_NAME="Ploy Srisuk" GIT_AUTHOR_EMAIL=ploy@example.com GIT_COMMITTER_NAME="Ploy Srisuk" GIT_COMMITTER_EMAIL=ploy@example.com
git init -q -b main "$D"; cd "$D"
c() { # c "msg" file content [author]
  mkdir -p "$(dirname "$2")"; printf '%b\n' "$3" >> "$2"; git add -A
  if [ -n "$4" ]; then GIT_AUTHOR_NAME="$4" GIT_AUTHOR_EMAIL="$(echo $4|tr ' ' .)@example.com" git commit -qm "$1"; else git commit -qm "$1"; fi; }
c "Initial project layout" README.md "# Harbor\nA tiny booking service."
c "Add server entry point" src/main.rs 'fn main() { println!("harbor"); }'
c "Add config loader" src/config.rs 'pub struct Config { pub port: u16 }' "Tanawat Kaew"
git tag v0.1.0
c "Add booking model" src/booking.rs 'pub struct Booking { pub id: u64 }'
git checkout -q -b feature/payments
c "Payments: Stripe-free invoice model" src/invoice.rs 'pub struct Invoice { pub total: i64 }' "Nok Chaiyo"
c "Payments: tax calculation" src/tax.rs 'pub fn vat(x: i64) -> i64 { x * 7 / 100 }' "Nok Chaiyo"
git checkout -q main
c "Fix off-by-one in date range" src/booking.rs 'pub fn nights(a: u32, b: u32) -> u32 { b - a }'
git checkout -q -b fix/timezone
c "Use Asia/Bangkok as default timezone" src/config.rs 'pub const TZ: &str = "Asia/Bangkok";' "Tanawat Kaew"
git checkout -q main
git merge -q --no-ff fix/timezone -m "Merge branch 'fix/timezone'"
c "Docs: deployment notes" docs/deploy.md "Deploy with docker compose."
git tag v0.2.0
git checkout -q -b feature/search
c "Search: index bookings by guest name" src/search.rs 'pub fn index() {}' "Mali Thong"
c "Search: Thai word segmentation" src/search.rs 'pub fn segment(s: &str) -> Vec<&str> { vec![s] }' "Mali Thong"
git checkout -q main
c "Bump dependencies" Cargo.toml '[package]\nname = "harbor"\nversion = "0.3.0"'
git init -q --bare "$D-remote.git"; git remote add origin "$D-remote.git"
git push -q origin main feature/payments v0.1.0 v0.2.0 2>/dev/null; git branch -q -u origin/main main
c "Local: rate limiting middleware" src/limit.rs 'pub struct Limiter;'
git worktree add -q "$D-feature-wt" feature/search
printf 'scratch\n' > notes.txt; git stash push -q -u -m "WIP: try new layout"
printf 'pub fn nights(a: u32, b: u32) -> u32 { b.saturating_sub(a) }\n' > src/booking.rs; git add src/booking.rs
printf '# Harbor\nA tiny booking service for guesthouses.\n\n## Run\ncargo run\n' > README.md
printf 'pub fn refund() {}\n' > src/refund.rs
echo "$D"
