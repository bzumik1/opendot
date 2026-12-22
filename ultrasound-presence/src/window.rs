fn bessel(x: f64) -> f64 {
    let quarter = x * x / 4.0;
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..64 {
        term *= quarter / f64::from(k * k);
        sum += term;
    }
    sum
}

pub fn kaiser(index: usize, length: usize, beta: f64) -> f64 {
    let half = (length - 1) as f64 / 2.0;
    let x = (index as f64 - half) / half;
    bessel(beta * (1.0 - x * x).max(0.0).sqrt()) / bessel(beta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bessel_function_matches_tabulated_values() {
        for (x, expected) in [(0.0, 1.0), (1.0, 1.266_065_877_8), (5.0, 27.239_871_823_6)] {
            assert!((bessel(x) - expected).abs() < 1e-9 * expected);
        }
    }

    #[test]
    fn the_window_is_symmetric_and_peaks_in_the_middle() {
        for index in 0..257 {
            let here = kaiser(index, 257, 10.0);
            assert!((here - kaiser(256 - index, 257, 10.0)).abs() < 1e-12);
            assert!((0.0..=1.0).contains(&here));
        }
        assert_eq!(kaiser(128, 257, 10.0), 1.0);
    }
}
