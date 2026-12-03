// Sotty: this file is Sotty's own code, not from vte (P-8).

//! Exporting and importing the parser state (`crate::handoff`): the bytes
//! already read can't be fed again, so a sequence cut in the middle is handed
//! over as the parser's own state.

use super::params::{Params, MAX_PARAMS};
use super::{Parser, State, MAX_INTERMEDIATES, MAX_OSC_PARAMS};
use crate::handoff::{self, In, Out};

/// Fixed numbers for [`State`], independent of the enum's layout.
const STATES: [State; 15] = [
    State::Ground,
    State::CsiEntry,
    State::CsiIgnore,
    State::CsiIntermediate,
    State::CsiParam,
    State::DcsEntry,
    State::DcsIgnore,
    State::DcsIntermediate,
    State::DcsParam,
    State::DcsPassthrough,
    State::Escape,
    State::EscapeIntermediate,
    State::OscString,
    State::SosPmString,
    State::ApcString,
];

impl Parser {
    /// The OSC limit set by [`Parser::set_osc_limit`].
    pub(crate) fn osc_limit(&self) -> usize {
        self.osc_limit
    }

    /// Everything but the OSC limit, which comes from the new process's
    /// configuration.
    pub(crate) fn export(&self, out: &mut Out) {
        let state = STATES.iter().position(|&s| s == self.state).expect("every state has a number");
        out.u(state as u64);
        // Only the parts in use: what lies past each length is left over from
        // earlier sequences and is written before it is read again.
        out.bytes(&self.intermediates[..self.intermediate_idx]);
        let (subparams, params, current, len) = self.params.raw();
        out.bytes(&subparams[..len]);
        for &p in &params[..len] {
            out.u(p.into());
        }
        out.u(current.into());
        out.u(self.param.into());
        out.bytes(&self.osc_raw);
        out.u(self.osc_num_params as u64);
        for &(begin, end) in &self.osc_params[..self.osc_num_params] {
            out.u(begin as u64);
            out.u(end as u64);
        }
        out.b(self.ignoring);
        out.bytes(&self.partial_utf8[..self.partial_utf8_len]);
        out.b(self.osc_overflow);
    }

    /// The inverse of [`Parser::export`]. An OSC already longer than
    /// `osc_limit` is treated as overflowed, as if it had grown past the limit
    /// here: it is dropped when it ends.
    pub(crate) fn import(r: &mut In, osc_limit: usize) -> handoff::Result<Parser> {
        let Some(&state) = STATES.get(r.usize()?) else {
            return handoff::corrupt("bad parser state");
        };
        let mut intermediates = [0u8; MAX_INTERMEDIATES];
        let used = r.bytes()?;
        let Some(slot) = intermediates.get_mut(..used.len()) else {
            return handoff::corrupt("too many intermediates");
        };
        slot.copy_from_slice(used);
        let intermediate_idx = used.len();
        let mut subparams = [0u8; MAX_PARAMS];
        let used = r.bytes()?;
        let Some(slot) = subparams.get_mut(..used.len()) else {
            return handoff::corrupt("too many parameters");
        };
        slot.copy_from_slice(used);
        let len = used.len();
        let mut values = [0u16; MAX_PARAMS];
        for v in &mut values[..len] {
            *v = r.u16()?;
        }
        let current = r.u8()?;
        let Some(params) = Params::from_raw(subparams, values, current, len) else {
            return handoff::corrupt("bad parser parameters");
        };
        let param = r.u16()?;
        let mut osc_raw = r.bytes()?.to_vec();
        let osc_num_params = r.upto(MAX_OSC_PARAMS as u64)? as usize;
        let mut osc_params = [(0usize, 0usize); MAX_OSC_PARAMS];
        for p in &mut osc_params[..osc_num_params] {
            *p = (r.usize()?, r.usize()?);
        }
        let ignoring = r.b()?;
        let mut partial_utf8 = [0u8; 4];
        let used = r.bytes()?;
        let Some(slot) = partial_utf8.get_mut(..used.len()) else {
            return handoff::corrupt("partial character too long");
        };
        slot.copy_from_slice(used);
        let partial_utf8_len = used.len();
        let mut osc_overflow = r.b()?;
        if osc_raw.len() > osc_limit {
            osc_raw.truncate(osc_limit);
            osc_overflow = true;
        }
        // Parameter bounds index into `osc_raw` when the OSC ends.
        for p in &mut osc_params[..osc_num_params] {
            p.0 = p.0.min(osc_raw.len());
            p.1 = p.1.min(osc_raw.len()).max(p.0);
        }
        Ok(Parser {
            state,
            intermediates,
            intermediate_idx,
            params,
            param,
            osc_raw,
            osc_params,
            osc_num_params,
            ignoring,
            partial_utf8,
            partial_utf8_len,
            osc_limit,
            osc_overflow,
        })
    }
}
