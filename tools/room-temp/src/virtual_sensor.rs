pub const STOCK_INTERVAL: f64 = 15.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Term {
    pub offset: i64,
    pub alpha: i64,
    pub weight: i64,
}

#[derive(Clone, Debug)]
pub struct VirtualSensor {
    terms: Vec<Term>,
    state: Vec<i64>,
}

impl VirtualSensor {
    pub fn new(terms: Vec<Term>) -> Self {
        let state = vec![0; terms.len()];
        VirtualSensor { terms, state }
    }

    pub fn update(&mut self, temperatures: &[i64]) -> i64 {
        assert_eq!(temperatures.len(), self.terms.len());
        let mut result = 0;
        for ((term, state), &t) in self.terms.iter().zip(&mut self.state).zip(temperatures) {
            let corrected = t - term.offset;
            if *state == 0 {
                *state = corrected;
            }
            *state = (term.alpha * corrected + (1000 - term.alpha) * *state) / 1000;
            result += term.weight * *state / 1000;
        }
        result
    }
}

pub fn time_constant(alpha: i64) -> f64 {
    -STOCK_INTERVAL / (1.0 - alpha as f64 / 1000.0).ln()
}
