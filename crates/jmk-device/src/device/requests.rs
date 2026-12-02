//! The configurator's requests. Each one is answered here or by a method in
//! the module for its area.

use embedded_storage::nor_flash::NorFlash;
use jmk_core::Output;
use jmk_proto::{
    Error,
    Info,
    PointerStatus,
    Request,
    Response,
    HOST_SCROLL_MS,
    MAX_KEYS,
    MAX_LAYERS,
    PROTOCOL_VERSION,
};

use super::{
    Device,
    Mode,
};
use crate::pins::Pins;

impl<P: Pins, F: NorFlash> Device<'_, P, F> {
    pub fn handle(&mut self, request: Request, out: &mut impl Output) -> Response {
        match self.try_handle(request, out) {
            Ok(response) => response,
            Err(error) => Response::Error(error),
        }
    }

    fn try_handle(&mut self, request: Request, out: &mut impl Output) -> Result<Response, Error> {
        // Any request may change the keymap; work its digest out again.
        self.digest = None;
        match request {
            Request::GetInfo => Ok(Response::Info(Info {
                protocol: PROTOCOL_VERSION,
                firmware: self.board.firmware,
                mcu: self.board.mcu,
                usable_pins: self.pins.usable(),
                max_keys: MAX_KEYS as u16,
                max_layers: MAX_LAYERS as u8,
                uid: self.board.uid,
            })),
            Request::GetHardware => Ok(Response::Hardware(self.config.hardware.clone())),
            Request::Peer(bytes) => self.ask_peer(bytes),
            Request::SetHardware(hardware) => self.set_hardware(hardware, out),
            Request::GetMoreWiring => Ok(Response::MoreWiring(self.config.more_wiring.clone())),
            Request::SetMoreWiring(more) => self.set_more_wiring(more, out),
            Request::GetDoubles => Ok(Response::Doubles(self.config.doubles.clone())),
            Request::SetDoubles(doubles) => self.set_doubles(doubles, out),
            Request::GetScan => Ok(Response::Scan(self.config.scan.clone())),
            Request::GetPower => Ok(Response::Power(self.config.power.clone())),
            Request::SetPower(power) => self.set_power(power),
            Request::GetLightPower => Ok(Response::LightPower(self.config.light_power)),
            Request::SetLightPower(pin) => self.set_light_power(pin),
            // Retired with protocol 27: one trackball became a list of pointers.
            Request::GetPointing | Request::SetPointing(_) => Err(Error::Unsupported),
            Request::GetPointers => {
                let list = self
                    .config
                    .pointers
                    .iter()
                    .zip(self.found)
                    .map(|(pointer, found)| PointerStatus { pointer: *pointer, found })
                    .collect();
                Ok(Response::Pointers(list))
            }
            Request::SetPointers(pointers) => self.set_pointers(pointers),
            Request::HostScroll(on) => {
                self.host_scroll = on.then_some(self.now + HOST_SCROLL_MS);
                Ok(Response::Ok)
            }
            Request::SetScan(scan) => self.set_scan(scan, out),
            Request::GetLayerCount => Ok(Response::LayerCount(self.config.layer_count)),
            Request::SetLayerCount(count) => self.set_layer_count(count, out),
            Request::GetActions { layer, pos } => self.get_actions(layer, pos),
            Request::SetActions { layer, pos, actions } => self.set_actions(layer, pos, actions),
            Request::GetHoldTapProfiles => {
                Ok(Response::HoldTapProfiles(self.config.profiles.iter().copied().collect()))
            }
            Request::SetHoldTapProfile { index, profile } => self.set_hold_tap_profile(index, profile),
            Request::GetCombos => Ok(Response::Combos(self.config.combos.clone())),
            Request::SetCombos(combos) => self.set_combos(combos, out),
            Request::GetComboOptions => Ok(Response::ComboOptions(self.config.combo_options.clone())),
            Request::SetComboOptions(options) => self.set_combo_options(options, out),
            Request::GetMacro { index, start } => self.get_macro(index, start),
            Request::SetMacro { index, start, steps } => self.set_macro(index, start, steps, out),
            Request::GetMeta => Ok(Response::Meta(self.config.meta.clone())),
            Request::SetMeta(meta) => {
                self.config.meta = meta;
                Ok(Response::Ok)
            }
            Request::GetLayout { start } => self.get_layout(start),
            Request::SetLayout { start, keys } => self.set_layout(start, keys),
            Request::GetKeyParts => Ok(Response::KeyParts(self.config.key_parts.clone())),
            Request::SetKeyParts(parts) => self.set_key_parts(parts),
            Request::GetBattery => self.get_battery(),
            Request::GetSplitStatus => self.get_split_status(),
            Request::Save => self.save(),
            Request::ResolveSplit { keep_this } => self.resolve_split(keep_this),
            Request::SplitAgreed { digest, revision } => self.split_agreed(digest, revision),
            Request::FactoryReset => self.factory_reset(out),
            Request::WatchKeys(on) => {
                self.watch_keys = on;
                // Report the layers afresh to whoever starts watching.
                self.reported_layers = None;
                Ok(Response::Ok)
            }
            Request::StartProbe(candidates) => self.start_probe(candidates, out),
            Request::StopProbe => {
                self.stop_probe();
                self.restart_scanning(out);
                Ok(Response::Ok)
            }
            Request::Reboot { bootloader } => {
                self.reboot = Some(bootloader);
                Ok(Response::Ok)
            }
            Request::HoldLow(None) => {
                if matches!(self.mode, Mode::Holding(_)) {
                    self.stop_probe();
                    self.restart_scanning(out);
                }
                Ok(Response::Ok)
            }
            Request::FindSensors => self.find_sensors(),
            Request::HoldLow(Some(pin)) => self.hold_low(pin, out),
            // `jmk_embassy::run` answers this itself, from its log. It only gets here
            // without one: in the simulator, or passed on over the split cable.
            Request::WatchLog(_) => Err(Error::Unsupported),
            Request::GetLighting => Ok(Response::Lighting(self.config.lighting.clone())),
            Request::SetLighting(lighting) => self.set_lighting(lighting),
            Request::IdentifyLed(led) => self.identify_led(led),
            Request::LoadLightingPattern(pattern) => self.load_pattern(pattern),
            Request::PlayLightingPattern => self.play_pattern(),
            Request::StopLightingPattern => self.stop_pattern(),
            Request::GetLayersWith => Ok(Response::LayersWith(self.config.layers_with)),
            Request::SetLayersWith(with) => self.set_layers_with(with, out),
            Request::GetIndicators => Ok(Response::Indicators(self.config.indicators.clone())),
            Request::SetIndicators(indicators) => self.set_indicators(indicators),
            Request::GetIndicatorLevels => Ok(Response::IndicatorLevels(self.config.indicator_levels.clone())),
            Request::SetIndicatorLevels(levels) => self.set_indicator_levels(levels),
            Request::GetLayerColors => Ok(Response::LayerColors(self.config.layer_colors.iter().copied().collect())),
            Request::SetLayerColors(colors) => self.set_layer_colors(colors),
            Request::GetMacroName { index } => self.get_macro_name(index),
            Request::GetLetterRows => Ok(Response::LetterRows(self.config.letter_rows.clone())),
            Request::SetLetterRows(rows) => {
                self.config.letter_rows = rows;
                Ok(Response::Ok)
            }
            Request::SetMacroName { index, name } => self.set_macro_name(index, name),
        }
    }
}
