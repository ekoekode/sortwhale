use std::cell::RefCell;

use sortwhale::load::{Governor, World};

struct Fake {
    readings: Vec<(f64, f64)>,
    at: f64,
}

impl World for Fake {
    fn read(&mut self) -> (Option<f64>, Option<f64>) {
        let (load, free) = if self.readings.len() > 1 { self.readings.remove(0) } else { self.readings[0] };
        (Some(load), Some(free))
    }
    fn now(&mut self) -> f64 {
        self.at
    }
    fn sleep(&mut self, seconds: f64) {
        self.at += seconds;
    }
}

#[test]
fn pauses_when_overloaded_and_comes_back_after_a_calm_minute() {
    let seen = RefCell::new(Vec::new());
    let mut g = Governor::new(true, Fake { readings: vec![(3.0, 0.5), (0.2, 0.5)], at: 0.0 });
    g.step(&|| Ok(()), &|level, _| seen.borrow_mut().push(level.to_string())).unwrap();
    assert_eq!(seen.borrow()[0], "paused");
    assert!(g.world.at >= 60.0);
    assert_ne!(g.level, "paused");
}

#[test]
fn with_autopause_off_it_only_slows() {
    let mut g = Governor::new(false, Fake { readings: vec![(3.0, 0.5)], at: 0.0 });
    g.step(&|| Ok(()), &|_, _| ()).unwrap();
    assert_eq!((g.level, g.why), ("slow", "Server overloaded"));
    assert!(g.world.at < 5.0);
}

#[test]
fn full_speed_ignores_load_but_not_memory() {
    let mut g = Governor::new(true, Fake { readings: vec![(9.0, 0.5)], at: 0.0 }).full_speed(true);
    g.step(&|| Ok(()), &|_, _| ()).unwrap();
    assert_eq!((g.level, g.world.at), ("full", 0.0));
    let mut g = Governor::new(true, Fake { readings: vec![(0.1, 0.01), (0.1, 0.5)], at: 0.0 }).full_speed(true);
    g.step(&|| Ok(()), &|_, _| ()).unwrap();
    assert!(g.world.at >= 60.0, "low memory still pauses");
}
