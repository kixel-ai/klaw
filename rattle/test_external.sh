#!/usr/bin/env bash
# Resolve exactly the working tree (including uncommitted changes) without
# fetching any history or relying on objects present in a partial clone.
set -euo pipefail
mkdir -p .tmp
work=$(mktemp -d "$PWD/.tmp/external.XXXXXXXX")
trap 'chmod -R u+w "$work" && rm -rf "$work"' EXIT
repo=$work/klaw
ours=$work/consumer
git init -q "$repo"
mkdir -p "$repo/rattle"
cp snek.toml "$repo"
cp -R rattle/klaw "$repo/rattle/"
test "$(tr -d '\r' <"$repo/rattle/klaw/snek.toml")" = 'deps = []'
git -C "$repo" add -f snek.toml rattle/klaw
git -C "$repo" -c user.name=klaw -c user.email=klaw@example.com -c commit.gpgSign=false -c core.hooksPath=/dev/null commit -qm snapshot
rev=$(git -C "$repo" rev-parse HEAD)

git init -q "$ours"
crate=$ours/rattle/consumer
mkdir -p "$crate"/{src,proofs}
cp rattle/klaw/proofs/Lib.antt "$crate/proofs"
echo 'deps = ["klaw"]' >"$crate/snek.toml"
cat >"$ours/snek.toml" <<TOML
repository = "example/consumer"
mir_url = "https://mir.moq.dev"
[external.klaw]
git = "https://example.com/klaw"
rev = "$rev"
path = "rattle/klaw"
TOML
cat >"$crate/src/lib.rt" <<'RATTLE'
#![targets("x86_64-linux")]
#![never_panics]
use klaw::{Disabled, Fair, Fairness, Machine, Step, checker, properties};

#[derive(Clone, Hash, Drop, Eq, PartialEq)]
struct Toggle(bool);

impl Machine for Toggle {
    type Event = ();
    fn events(&self, out: &mut Vec<()>) { out.push(()); }
    fn step(&self, (): (), cx: &mut Step<Self>) -> Result<(), Disabled> {
        cx.mutate().0 = !self.0;
        Ok(())
    }
}

impl Fair for Toggle {
    type Class = ();
    fn fairness(&self, _event: &(), _next: &Self, out: &mut Vec<Fairness>) {
        out.push(Fairness::Weak(()));
    }
}

pub fn check(goal: bool) -> bool {
    let tests = properties::<Toggle>()
        .eventually("goal", |s| s.0 == goal)
        .settles("valid", |_| true)
        .leads_to("respond", |s| s.0 != goal, |s| s.0 == goal)
        .steps_settle("alternate", |s, t| s.0 != t.0);
    checker(Toggle(false)).live(tests).is_ok()
}
RATTLE

cd "$ours"
git add .
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0="url.$repo.insteadOf" GIT_CONFIG_VALUE_0=https://example.com/klaw
export CARGO_MANIFEST_DIR="$ours"
"$@" prove rattle/consumer
