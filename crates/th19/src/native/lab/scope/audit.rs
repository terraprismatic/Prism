//! Opt-in differential test in the actual v1.10c process. Measure vanilla
//! before registering any hooks, then invoke the exact trial entry point.
use super::*;

pub(super) static ACTIVE: AtomicBool = AtomicBool::new(false);

struct Case {
    count: u32,
    shape: Shape,
    line: Line,
}

fn cases() -> Vec<Case> {
    let mut tests = Vec::new();
    let mut seed = 1u32;
    let mut coord = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ((seed >> 8) as f32 / 65536.0) - 128.0
    };
    for count in [3, 4, 5, 6, 8, 16, 17] {
        for radii in [[100., 100.], [100., 40.], [40., 100.], [0., 0.]] {
            for angle in [
                0.,
                -0.,
                0.37,
                std::f32::consts::PI,
                -std::f32::consts::PI,
                8.3,
            ] {
                let shape = [0., 0., radii[0], radii[1], angle].map(f32::to_bits);
                let mut push = |line: [f32; 4]| {
                    tests.push(Case {
                        count,
                        shape,
                        line: line.map(f32::to_bits),
                    })
                };
                // Force a complete traversal before testing a partial hit.
                push([180., 180., 190., 190.]);
                push([60., 15., 60., 20.]);
                push([100., 0., 100., 0.]);
                push([100., 0., 100., 20.]);
                push([100.0f32.next_up(), -1., 100.0f32.next_up(), 1.]);
                push([100.0f32.next_down(), -1., 100.0f32.next_down(), 1.]);
                push([100., 0., 0., 0.]);
                push([-100., 0., 100., 0.]);
                for _ in 0..256 {
                    push([coord(), coord(), coord(), coord()]);
                }
            }
        }
    }
    tests
}

fn measure(tests: &[Case], target: usize) -> (Vec<u8>, u128) {
    let mut answers = Vec::with_capacity(tests.len());
    let start = Instant::now();
    for case in tests {
        // SAFETY: Both verified native entries accept the same inputs.
        answers.push(unsafe { invoke(target, case.count, &case.line, &case.shape) });
    }
    (answers, start.elapsed().as_micros())
}

pub(in crate::native::lab) struct Reference {
    tests: Vec<Case>,
    stock: Vec<u8>,
    micros: u128,
}

pub(in crate::native::lab) fn reference() -> Reference {
    let tests = cases();
    let (stock, micros) = measure(&tests, lab_base() + POLYGON);
    Reference {
        tests,
        stock,
        micros,
    }
}

impl Reference {
    pub(in crate::native::lab) fn run(self) {
        let (got, micros) = measure(&self.tests, query as usize);
        let differences = got.iter().zip(&self.stock).filter(|(a, b)| a != b).count();
        // A line crossing the first edge of a star. Using one radius for
        // both endpoints misses it, even with identical native arithmetic.
        let line = [60., 15., 60., 20.].map(f32::to_bits);
        let crossing = |r0, r1| {
            let shape = [0., 0., r0, r1, 0.].map(f32::to_bits);
            // SAFETY: Same valid native arguments used by the test matrix.
            unsafe { invoke(lab_base() + POLYGON, 3, &line, &shape) }
        };
        let witness = [
            crossing(100., 40.),
            crossing(100., 100.),
            crossing(40., 40.),
        ];
        report(
            json!({"event":"scope_benchmark","cases":got.len(),"changes":differences,
            "vanilla_us":self.micros,"prism_us":micros,"hits":self.stock.iter().filter(|&&a| a!=0).count(),
            "alternating_vs_uniform":witness}),
        );
        if differences != 0 {
            std::process::exit(1);
        }
        CACHE.with_borrow_mut(|cache| *cache = Cache::default());
        ACTIVE.store(true, Ordering::Relaxed);
    }
}

pub(super) fn observe(key: Key, result: Option<u8>, line: &Line) {
    static QUERIES: AtomicU32 = AtomicU32::new(0);
    let queries = QUERIES.fetch_add(1, Ordering::Relaxed) + 1;
    if queries.is_power_of_two() {
        report(
            json!({"event":"scope_query","queries":queries,"count":key.count,"shape":key.shape}),
        );
    }
    let Some(cached) = result else { return };
    // SAFETY: Use the stock polygon function with the same arguments.
    let original = unsafe { invoke(lab_base() + POLYGON, key.count, line, &key.shape) };
    if cached != original {
        report(
            json!({"event":"scope_mismatch","count":key.count,"shape":key.shape,"line":line,"cached":cached,"original":original}),
        );
        std::process::exit(1);
    }
    static CHECKS: AtomicU32 = AtomicU32::new(0);
    let n = CHECKS.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        report(
            json!({"event":"scope_verified","checks":n,"count":key.count,
            "equal_radii":key.shape[2]==key.shape[3]}),
        );
    }
}
