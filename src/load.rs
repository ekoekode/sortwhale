//! Ease off when the server is busy: slow down, pause if it gets bad, carry on when it calms.
//! Readings come from /proc, which inside a container describes the whole machine. Without /proc
//! (a Mac) nothing is read and the work runs at full speed.
use std::time::{Duration, Instant};

use crate::Result;

const BUSY_LOAD: f64 = 1.0; // load average per processor core; includes waiting on disks
const OVER_LOAD: f64 = 2.5;
const CALM_LOAD: f64 = 2.0;
const LOW_FREE: f64 = 0.12; // share of memory still available
const OUT_FREE: f64 = 0.06;
const CALM_FREE: f64 = 0.09;
const CHECK: f64 = 5.0; // seconds between readings
const CALM: f64 = 60.0; // seconds of calm before an automatic pause ends
const LAG: f64 = 0.25; // a step this slow, and 5x its usual time, also means "slow down"
const MOST: u32 = 8; // slowest: rest 8 times as long as the work took

/// Let other work on the server go first. Linux applies this to the calling thread only.
pub fn background() {
    #[cfg(target_os = "linux")]
    // SAFETY: both calls only lower this thread's CPU and disk priority.
    unsafe {
        libc::nice(10);
        // ionice: this thread (1, 0), best-effort class (2), lowest level (7). Ignored if refused.
        libc::syscall(libc::SYS_ioprio_set, 1, 0, (2 << 13) | 7);
    }
}

/// (load per core, share of memory available); None where it cannot be told.
pub fn read() -> (Option<f64>, Option<f64>) {
    let load = std::fs::read_to_string("/proc/loadavg").ok().and_then(|s| {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Some(s.split_whitespace().next()?.parse::<f64>().ok()? / cores as f64)
    });
    let free = std::fs::read_to_string("/proc/meminfo").ok().and_then(|s| {
        let get = |key: &str| -> Option<f64> {
            let line = s.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
            line.split_whitespace().next()?.parse().ok()
        };
        // MemAvailable is missing on old kernels
        let have = get("MemAvailable")
            .or_else(|| Some(get("MemFree")? + get("Buffers").unwrap_or(0.0) + get("Cached").unwrap_or(0.0)))?;
        Some(have / get("MemTotal")?)
    });
    (load, free)
}

/// What the governor sees of the world, so tests can supply it.
pub trait World {
    fn read(&mut self) -> (Option<f64>, Option<f64>);
    fn now(&mut self) -> f64;
    fn sleep(&mut self, seconds: f64);
}

pub struct Machine(Instant);

impl Default for Machine {
    fn default() -> Self {
        Machine(Instant::now())
    }
}

impl World for Machine {
    fn read(&mut self) -> (Option<f64>, Option<f64>) {
        read()
    }
    fn now(&mut self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
    fn sleep(&mut self, seconds: f64) {
        std::thread::sleep(Duration::from_secs_f64(seconds));
    }
}

pub struct Governor<W: World = Machine> {
    pub world: W,
    autopause: bool,
    full_speed: bool,
    pub level: &'static str,
    pub why: &'static str,
    factor: u32,
    checked: Option<f64>,
    usual: f64,
    recent: Option<f64>,
    mark: Option<f64>,
}

impl<W: World> Governor<W> {
    pub fn new(autopause: bool, world: W) -> Self {
        Governor {
            world, autopause, full_speed: false, level: "full", why: "", factor: 0,
            checked: None, usual: f64::MAX, recent: None, mark: None,
        }
    }

    /// Full speed: take no notice of a busy server. Running out of memory still counts.
    pub fn full_speed(mut self, on: bool) -> Self {
        self.full_speed = on;
        self
    }

    pub fn is_full_speed(&self) -> bool {
        self.full_speed
    }

    /// What is wrong now: (0 fine, 1 busy, 2 overloaded), the reason, and whether calm.
    pub fn look(&mut self) -> (u8, &'static str, bool) {
        let (load, free) = self.world.read();
        let (load, free) = (load.unwrap_or(0.0), free.unwrap_or(1.0));
        if self.full_speed {
            return if free < OUT_FREE { (2, "Server memory low", false) } else { (0, "", free > CALM_FREE) };
        }
        let calm = load < CALM_LOAD && free > CALM_FREE;
        let slow_disks = self.recent.is_some_and(|r| r > LAG.max(5.0 * self.usual));
        let (level, why) = if free < OUT_FREE {
            (2, "Server memory low")
        } else if load > OVER_LOAD {
            (2, "Server overloaded")
        } else if free < LOW_FREE {
            (1, "Server memory getting low")
        } else if load > BUSY_LOAD {
            (1, "Server busy")
        } else if slow_disks {
            (1, "disks responding slowly")
        } else {
            (0, "")
        };
        (level, why, calm)
    }

    /// Call between pieces of work: rests or waits as needed. `check` is asked while
    /// waiting and fails to give up; `shown` hears of a pause so it can be displayed.
    pub fn step(&mut self, check: &dyn Fn() -> Result<()>, shown: &dyn Fn(&str, &str)) -> Result<()> {
        let now = self.world.now();
        let worked = self.mark.map_or(0.0, |m| (now - m).max(0.0));
        if self.mark.is_some() {
            self.usual = worked.min(self.usual.min(1e12) * 1.001 + 1e-6);
            self.recent = Some(self.recent.map_or(worked, |r| r * 0.8 + worked * 0.2));
        }
        if self.checked.is_none_or(|c| now - c >= CHECK) {
            self.checked = Some(now);
            let (mut level, mut why, _) = self.look();
            if level == 2 && self.autopause {
                self.wait(why, check, shown)?;
                (level, why, _) = self.look();
            }
            if level > 0 {
                self.factor = if level == 1 { MOST.min((self.factor * 2).max(1)) } else { MOST };
                (self.level, self.why) = ("slow", why);
            } else {
                self.factor /= 2;
                if self.factor == 0 {
                    (self.level, self.why) = ("full", "");
                }
            }
            shown(self.level, self.why);
        }
        if self.factor > 0 {
            self.world.sleep(2.0f64.min(worked.max(0.01) * f64::from(self.factor)));
        }
        self.mark = Some(self.world.now());
        Ok(())
    }

    fn wait(&mut self, why: &'static str, check: &dyn Fn() -> Result<()>, shown: &dyn Fn(&str, &str)) -> Result<()> {
        (self.level, self.why) = ("paused", why);
        shown(self.level, self.why);
        self.recent = None; // old timings say nothing about how things are now
        let mut since = None;
        loop {
            check()?;
            self.world.sleep(0.5);
            let now = self.world.now();
            if self.checked.is_some_and(|c| now - c < CHECK) {
                continue;
            }
            self.checked = Some(now);
            let (_, why, calm) = self.look();
            if !calm {
                since = None;
                if !why.is_empty() {
                    self.why = why;
                    shown(self.level, self.why);
                }
            } else if now - *since.get_or_insert(now) >= CALM {
                break;
            }
        }
        (self.level, self.factor) = ("slow", 1); // come back gently
        Ok(())
    }
}
