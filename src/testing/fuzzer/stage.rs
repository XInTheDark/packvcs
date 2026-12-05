//! The cast of one history and the actions they take.

use super::invariants::Ledger;
use super::rng::Rng;
use super::{actors, chaos};
use crate::Result;
use crate::compact::Task;
use crate::meta::CdcConfig;
use crate::repo::{Guard, InitOptions};
use crate::testing::clock::{DAY, HOUR};
use crate::testing::fuse::FakeMount;
use crate::testing::harness::{Client, Scratch, World};
use crate::testing::scenarios::support::stored;

pub(super) struct Actor {
    pub name: String,
    pub client: Client,
    pub mount: Option<FakeMount>,
}

pub(super) struct Stage {
    pub world: World,
    /// Compactors first, then other direct clients, then mounted ones.
    pub actors: Vec<Actor>,
    pub compactors: usize,
    pub observer: Client,
    pub ledger: Ledger,
    pub lag: u64,
    pub trace: Vec<String>,
}

fn cast(world: &World, rng: &mut Rng) -> (Vec<Actor>, usize) {
    let compactors = 1 + rng.index(2);
    let mounts = 1 + rng.index(2);
    let total = (3 + rng.index(3)).max(compactors + mounts);
    let mut actors = Vec::new();
    for n in 0..total {
        let name = format!("actor{n}");
        let (client, mount) = if n >= total - mounts {
            let (client, mount) = world.mounted(&name, HOUR);
            (client, Some(mount))
        } else {
            (world.direct(&name), None)
        };
        actors.push(Actor {
            name,
            client,
            mount,
        });
    }
    (actors, compactors)
}

fn options(actors: &[Actor], compactors: usize) -> InitOptions {
    InitOptions {
        mixed_clients: true,
        compactors: actors[..compactors]
            .iter()
            .map(|a| a.client.env.client_id.to_string())
            .collect(),
        cdc: CdcConfig {
            min_blob_size: 64 << 10,
            min_chunk_size: 4 << 10,
            avg_chunk_size: 16 << 10,
            max_chunk_size: 64 << 10,
            ..CdcConfig::default()
        },
        ..InitOptions::default()
    }
}

/// Failures the faults of a history may legitimately cause.
fn tolerated(outcome: Result<()>, allowed: &[u8], what: &str, trace: &[String]) {
    if let Err(error) = outcome {
        assert!(
            allowed.contains(&error.exit_code()),
            "{what} failed unexpectedly: {error}\n{}",
            trace.join("\n")
        );
    }
}

impl Stage {
    pub fn new(rng: &mut Rng) -> Stage {
        let mut world = World::new();
        // Different names in different histories, the same ones on a replay.
        world.reseed(rng.below(u64::MAX));
        let (actors, compactors) = cast(&world, rng);
        world.init(&actors[0].client, options(&actors, compactors));
        let observer = world.direct("observer");
        let all = Scratch::new(&world.directory("all"), world.format, world.clock.clone());
        Stage {
            ledger: Ledger::new(all),
            world,
            actors,
            compactors,
            observer,
            lag: 0,
            trace: Vec::new(),
        }
    }

    fn note(&mut self, step: u64, what: &str, who: usize) {
        let name = &self.actors[who].name;
        self.trace.push(format!("{step}: {name} {what}"));
    }

    /// A mount cannot ask for one copy of a duplicated name. If the copy it is
    /// given is damaged it must fail loudly, until a direct client dedupes.
    fn given_a_damaged_duplicate(&self, who: usize, outcome: &Result<()>) -> bool {
        let Err(error) = outcome else {
            return false;
        };
        let message = error.to_string();
        let duplicated =
            |path: &String| message.contains(path) && self.world.drive.copies(path) > 1;
        self.actors[who].mount.is_some()
            && error.exit_code() == 3
            && stored(&self.world).iter().any(duplicated)
    }

    fn client_outcome(&self, who: usize, outcome: Result<()>, allowed: &[u8], what: &str) {
        if !self.given_a_damaged_duplicate(who, &outcome) {
            tolerated(outcome, allowed, what, &self.trace);
        }
    }

    pub fn step(&mut self, rng: &mut Rng, step: u64) {
        let who = rng.index(self.actors.len());
        match rng.below(100) {
            0..24 => self.commit(rng, step, who),
            24..46 => self.push(rng, step, who),
            46..55 => {
                self.note(step, "fetches", who);
                let outcome = self.actors[who].client.fetch().map(drop);
                self.client_outcome(who, outcome, &[1], "fetch");
            }
            55..59 => {
                self.note(step, "settles a conflict", who);
                let outcome = actors::resolve(&self.actors[who].client, rng);
                self.ledger
                    .collect(&self.actors[who].name, &self.actors[who].client);
                self.client_outcome(who, outcome, &[1, 4], "resolve");
            }
            59..70 => self.mount_event(rng, step, who),
            70..84 => self.maintain(rng, step),
            84..88 => {
                self.note(step, "is about to suffer a crash", who);
                chaos::arm_crash(&self.world, rng);
                match rng.chance(60) {
                    true => self.maintain(rng, step),
                    false => self.push(rng, step, who),
                }
                self.world.drive.clear_faults();
            }
            88..91 => {
                self.note(step, "sees a duplicate appear", who);
                chaos::duplicate(&self.world, rng);
            }
            91..94 => {
                self.lag = if self.lag == 0 { 1 + rng.below(12) } else { 0 };
                self.world.drive.set_list_lag(self.lag);
                if self.lag == 0 {
                    // Files written under the old lag are still catching up.
                    self.world.clock.advance(20);
                }
                self.note(step, &format!("lists with {}s lag", self.lag), who);
            }
            _ => {
                let seconds = if rng.chance(20) {
                    rng.below(4 * DAY)
                } else {
                    rng.below(HOUR)
                };
                self.world.clock.advance(seconds);
                self.note(step, &format!("waits {seconds}s"), who);
            }
        }
    }

    fn commit(&mut self, rng: &mut Rng, step: u64, who: usize) {
        self.note(step, "commits", who);
        self.world.clock.advance(1);
        actors::commit(&self.actors[who].client, rng);
        self.ledger
            .collect(&self.actors[who].name, &self.actors[who].client);
    }

    fn push(&mut self, rng: &mut Rng, step: u64, who: usize) {
        self.note(step, "pushes", who);
        self.ledger
            .collect(&self.actors[who].name, &self.actors[who].client);
        let outcome = actors::push(&self.actors[who].client, rng);
        self.client_outcome(who, outcome, &[1, 4], "push");
    }

    fn mount_event(&mut self, rng: &mut Rng, step: u64, who: usize) {
        let mounted: Vec<usize> = (0..self.actors.len())
            .filter(|&i| self.actors[i].mount.is_some())
            .collect();
        let target = *rng.pick(&mounted).unwrap_or(&who);
        let Some(mount) = self.actors[target].mount.clone() else {
            return;
        };
        if rng.chance(6) {
            self.note(step, "loses its cache", target);
            mount.wipe();
        } else {
            self.note(step, "uploads some queued files", target);
            chaos::flush_some(&mount, rng);
        }
    }

    fn maintain(&mut self, rng: &mut Rng, step: u64) {
        let who = rng.index(self.compactors);
        let task = if rng.chance(65) {
            Task::Compact
        } else {
            Task::Gc
        };
        self.note(step, &format!("runs {task:?}"), who);
        let outcome = self.actors[who].client.maintain(task, &Default::default());
        let wrote = outcome.as_ref().is_ok_and(|r| r.manifest.is_some());
        // A crashed run leaves its lease behind, so the next one may be skipped.
        tolerated(outcome.map(drop), &[1, 6], "maintenance", &self.trace);
        if wrote && self.compactors == 1 && self.lag == 0 {
            self.ledger.finalize(&self.observer);
        }
    }

    /// Checks the invariants against what a direct reader sees now.
    pub fn judge(&mut self, step: u64) {
        self.ledger.observe(&self.world);
        if self.lag != 0 {
            return;
        }
        let trace = self.trace.join("\n");
        let view = self
            .observer
            .open()
            .and_then(|r| r.view(Guard::Reader))
            .unwrap_or_else(|e| panic!("the observer cannot read: {e}\n{trace}"));
        self.ledger.check(&view, &trace);
        if step.is_multiple_of(17) {
            // Invariant 3: history of the reader makes no difference.
            let name = format!("newcomer{step}");
            let newcomer = self.world.direct(&name);
            let fresh = newcomer.state().expect("a fresh reader");
            assert_eq!(&fresh, view.state(), "readers disagree\n{trace}");
            std::fs::remove_dir_all(self.world.directory(&name)).ok();
        }
    }
}
