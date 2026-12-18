use crate::decimate::Decimator;
use crate::frame::{FULL_SCALE, Layout};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub wideband: Vec<Vec<f32>>,
    pub voice_mics: Vec<Vec<f32>>,
    pub voice_refs: Vec<Vec<f32>>,
}

#[derive(Clone, Debug)]
pub struct FrontEnd {
    mics: Vec<usize>,
    refs: Vec<usize>,
    mic_dec: Vec<Decimator>,
    ref_dec: Vec<Decimator>,
    wideband: bool,
}

impl FrontEnd {
    pub fn new(layout: &Layout, wideband: bool) -> Option<FrontEnd> {
        let mics = layout.mics();
        let refs = layout.refs();
        let dec = Decimator::to_voice(layout.rate)?;
        Some(FrontEnd {
            mic_dec: vec![dec.clone(); mics.len()],
            ref_dec: vec![dec; refs.len()],
            mics,
            refs,
            wideband,
        })
    }

    pub fn process(&mut self, gated: &[Vec<i32>]) -> Output {
        let norm =
            |c: &[i32]| -> Vec<f64> { c.iter().map(|&s| f64::from(s) / FULL_SCALE).collect() };
        let mut out = Output::default();
        for (k, &m) in self.mics.iter().enumerate() {
            let x = norm(&gated[m]);
            if self.wideband {
                out.wideband.push(x.iter().map(|&v| v as f32).collect());
            }
            out.voice_mics.push(
                self.mic_dec[k]
                    .run(&x)
                    .into_iter()
                    .map(|v| v as f32)
                    .collect(),
            );
        }
        for (k, &r) in self.refs.iter().enumerate() {
            let x = norm(&gated[r]);
            out.voice_refs.push(
                self.ref_dec[k]
                    .run(&x)
                    .into_iter()
                    .map(|v| v as f32)
                    .collect(),
            );
        }
        out
    }
}
