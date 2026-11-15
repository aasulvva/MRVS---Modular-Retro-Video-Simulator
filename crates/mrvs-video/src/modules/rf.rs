//! `signal.rf`: the RF signal module (SPEC §2.2). A composite or S-Video input is modulated
//! onto a vision carrier ([`Modulator`]) at a signal strength; an RF input gets the channel's
//! level change. The receiver is in `convert.a2a` and `convert.adc`.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec, Params, PortSpec,
    Ports, Unit,
};
use mrvs_core::signal::{AnalogField, Signal, SignalForm, SignalFormat, SignalKind};

use super::settings::{advanced, boolean, float, rf_system, rf_system_param};
use crate::rf::{Modulator, ModulatorSpec};

pub const TYPE_ID: &str = "signal.rf";

fn params() -> Vec<ParamSpec> {
    const TX: &str = "Transmitter";
    const CHANNEL: &str = "Channel";
    let d = ModulatorSpec::default();
    vec![
        rf_system_param(
            "The transmission system: the sidebands, sound carrier and modulation levels \
             (BT.1701). It must have the signal's lines (M 525, the rest 625).",
            TX,
        ),
        float(
            "strength_dbuv",
            "Signal strength",
            "The peak envelope at the receiver's input (75 Ω): 70 dBµV is a clean picture, \
             about 50 snow you notice, 30 a picture deep in snow.",
            TX,
            (0.0, 100.0, Unit::DbMicrovolts),
            d.strength_dbuv,
        ),
        boolean(
            "sound_carrier",
            "Sound carrier",
            "The (unmodulated) sound carrier at the system's offset and level.",
            TX,
            d.sound_carrier,
        ),
        advanced(float(
            "sound_level_db",
            "Sound level",
            "The sound carrier's level against the system's.",
            TX,
            (-20.0, 10.0, Unit::Db),
            d.sound_level_db,
        )),
        float(
            "level_change_db",
            "Level change",
            "Gain (or, negative, loss) on the way, after the modulator or on an RF input: a \
             splitter, a long cable, an amplifier.",
            CHANNEL,
            (-60.0, 20.0, Unit::Db),
            0.0,
        ),
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "RF",
        category: Category::Signal,
        description: "RF: modulates a composite or S-Video signal onto a vision carrier, as a \
                      transmitter or a VCR's or console's RF modulator did (vestigial \
                      sideband, negative or positive modulation, the sound carrier), at a \
                      signal strength in dBµV; or changes an RF signal's level. A2A and the \
                      ADC receive it.",
        params: params(),
        presets: Vec::new(),
        factory,
    }
}

/// What `params` describe: the modulator, and the level change as a gain.
fn settings(params: &Params) -> (ModulatorSpec, f64) {
    (
        ModulatorSpec {
            system: rf_system(params),
            strength_dbuv: params.f64("strength_dbuv"),
            sound_carrier: params.bool("sound_carrier"),
            sound_level_db: params.f64("sound_level_db"),
            ..ModulatorSpec::default()
        },
        libm::pow(10.0, params.f64("level_change_db") / 20.0),
    )
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let (spec, gain) = settings(params);
    Ok(Box::new(RfModule {
        spec,
        gain,
        modulator: None,
    }))
}

struct RfModule {
    spec: ModulatorSpec,
    gain: f64,
    /// `None` on an RF input.
    modulator: Option<Modulator>,
}

impl Module for RfModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::Analog)],
            outputs: vec![PortSpec::new("out", SignalKind::Analog)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::Analog(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [ANALOG] input (composite, S-Video or RF)".into(),
            ));
        };
        if input.form == SignalForm::Rf {
            self.modulator = None;
            return Ok(vec![SignalFormat::Analog(*input)]);
        }
        let modulator = Modulator::new(*input, &self.spec)?;
        let out = modulator.format();
        self.modulator = Some(modulator);
        Ok(vec![SignalFormat::Analog(out)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        if self.modulator.is_none() && self.gain == 1.0 {
            out.push_shared(0, input);
            return Ok(());
        }
        let Signal::Analog(field) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG] field".into(),
            ));
        };
        let mut rf: AnalogField = match &self.modulator {
            Some(m) => m.process(field, &ctx.seeder)?,
            None => field.clone(),
        };
        if self.gain != 1.0 {
            let g = self.gain as f32;
            for ch in 0..2 {
                rf.channel_mut(ch).iter_mut().for_each(|v| *v *= g);
            }
        }
        out.push(0, Signal::Analog(rf));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rf::RfSystem;
    use mrvs_core::module::{ParamValue, Registry};

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Signal);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(settings(&p), (ModulatorSpec::default(), 1.0));
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("rf_system", ParamValue::Enum("i".into())),
                    ("strength_dbuv", ParamValue::Float(40.0)),
                    ("sound_carrier", ParamValue::Bool(false)),
                    ("sound_level_db", ParamValue::Float(-6.0)),
                    ("level_change_db", ParamValue::Float(-20.0)),
                ],
            )
            .unwrap();
        let (spec, gain) = settings(&p);
        assert_eq!(
            spec,
            ModulatorSpec {
                system: Some(RfSystem::I),
                strength_dbuv: 40.0,
                sound_carrier: false,
                sound_level_db: -6.0,
                ..ModulatorSpec::default()
            }
        );
        assert!((gain - 0.1).abs() < 1e-12);
    }
}
