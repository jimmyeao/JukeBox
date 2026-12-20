use super::*;

impl DecoderThread {
    /// At the planned point in the outgoing song, bring the next one in.
    pub(super) fn maybe_start_mix(&mut self) {
        let plan = {
            let p = self.sh.mix_plan.lock().unwrap();
            match (p.as_ref(), self.cur.as_ref()) {
                (Some(p), Some(c)) if p.from == c.item.id => p.clone(),
                _ => return,
            }
        };
        let heard = self.cur.as_ref().map(|c| c.pos()).unwrap_or(0.0) - self.cur_lag();
        if heard < plan.out_at {
            return;
        }
        let late = heard - plan.out_at;
        let left = plan.end - heard;
        // Well past the mix point (a skip, or a plan that came late): a beat-match
        // moves on to the next bar line still ahead, the incoming song as many
        // bars on, so it stays on the beat; with too little music left for two
        // bars, a short fade over what remains; under two seconds, none at all.
        let mut fade_now = false;
        if late > 0.25 {
            let bar = plan.beat * 4.0;
            if plan.matched {
                let k = (late / bar).ceil();
                let at = plan.out_at + k * bar;
                let len = plan.len.min(((plan.end - at) / bar).floor() * bar);
                if len >= 2.0 * bar {
                    let mut p = plan.clone();
                    (p.out_at, p.in_at, p.len) = (at, plan.in_at + k * bar * plan.speed, len);
                    log::info!(
                        "mix {}->{}: skipped past it, now from {at:.1}s over {len:.1}s",
                        plan.from,
                        plan.to
                    );
                    *self.sh.mix_plan.lock().unwrap() = Some(p);
                    return;
                }
            }
            if left < 2.0 {
                *self.sh.mix_plan.lock().unwrap() = None;
                return; // plays straight on into the next song
            }
            fade_now = true;
        }
        // A song that came in on a mix is still easing back to normal speed:
        // the plan assumed it already had, so its beats won't line up. Fade.
        if plan.matched && !self.cur.as_ref().is_some_and(|c| c.exact) {
            log::info!(
                "mix {}->{}: outgoing position uncertain after a seek, fading instead",
                plan.from,
                plan.to
            );
            fade_now = true;
        }
        if plan.matched && self.lane.as_ref().is_some_and(|l| l.gliding()) {
            log::info!(
                "mix {}->{}: outgoing song still changing speed, fading instead",
                plan.from,
                plan.to
            );
            fade_now = true;
        }
        *self.sh.mix_plan.lock().unwrap() = None;
        let Some(t) = (self.hooks.next)() else { return };
        let mut plain = t.item.id != plan.to || fade_now || !plan.matched;
        let fade = crate::mix::FADE_SECS;
        let (in_at, mut speed, mut len, mut beat) = if t.item.id != plan.to {
            // The queue changed since planning: still mix, but plainly.
            (0.0, 1.0, plan.len.min(fade).min(left.max(0.5)), 0.5)
        } else if fade_now {
            (plan.in_at, 1.0, left.min(fade), 0.5)
        } else {
            (
                plan.in_at + late * plan.speed,
                plan.speed,
                plan.len - late,
                plan.beat,
            )
        };
        let mut inc = match open_track(&t) {
            Ok(a) => a,
            Err(e) => {
                log::warn!("cannot mix into {}: {e:#}", t.path.display());
                (self.hooks.error)(t.item.id, format!("{e:#}"));
                return;
            }
        };
        // Exact, as the plan was measured; an entry point is rarely far in.
        if in_at < 120.0 {
            skip_to(&mut inc, in_at);
        } else {
            seek_to(&mut inc, in_at);
        }
        if !plain && !inc.exact {
            log::info!(
                "mix {}->{}: incoming position uncertain after a seek, fading instead",
                plan.from,
                plan.to
            );
            (plain, speed, len, beat) = (true, 1.0, len.min(fade), 0.5);
        }
        let Some(lane) = Lane::new(inc.rate, self.out_rate, speed) else {
            (self.hooks.requeue)(vec![t.item]);
            return;
        };
        let rate = self.out_rate as f64;
        // The trim matches the incoming song to the outgoing one as recorded;
        // levelling already moves each, so allow for their gains.
        let trim = if t.item.id == plan.to {
            (plan.trim * self.sh.gain(plan.from) / self.sh.gain(plan.to)).clamp(0.5, 2.0)
        } else {
            1.0
        };
        let mixer = Mixer::new(
            (len * rate) as u64,
            (beat * rate) as u64,
            plan.style,
            self.out_rate,
            plain,
            trim,
        );
        *self.sh.pending.lock().unwrap() = Some(t.item.clone());
        let skip_b = lane.delay();
        self.mix = Some(MixState {
            inc,
            lane,
            a: Default::default(),
            b: Default::default(),
            mixer,
            out_ended: false,
            in_ended: false,
            switched: false,
            skip_b,
        });
    }

    pub(super) fn mix_step(&mut self) {
        let (need_a, out_ended) = {
            let m = self.mix.as_ref().unwrap();
            (m.a[0].len() <= m.b[0].len() || m.in_ended, m.out_ended)
        };
        if need_a && !out_ended {
            let got = match self.cur.as_mut() {
                Some(c) => match read(c) {
                    Got::Audio(rate, mut l, mut r, end) => {
                        level(c, self.sh.gain(c.item.id), &mut l, &mut r);
                        Got::Audio(rate, l, r, end)
                    }
                    other => other,
                },
                None => Got::End,
            };
            match got {
                Got::Nothing => {}
                Got::End => self.end_outgoing(),
                Got::Audio(rate, l, r, end) => {
                    self.play_cur(rate, l, r);
                    if end {
                        self.end_outgoing();
                    }
                }
            }
        } else {
            let m = self.mix.as_mut().unwrap();
            if !m.in_ended {
                let mut o = [Vec::new(), Vec::new()];
                match read(&mut m.inc) {
                    Got::Nothing => {}
                    Got::End => {
                        m.in_ended = true;
                        m.lane.drain(&mut o);
                    }
                    Got::Audio(_, mut l, mut r, end) => {
                        let g = self.sh.gain(m.inc.item.id);
                        level(&mut m.inc, g, &mut l, &mut r);
                        m.lane.push(&l, &r, &mut o);
                        if end {
                            m.in_ended = true;
                            m.lane.drain(&mut o);
                        }
                    }
                }
                let skip = m.skip_b.min(o[0].len());
                m.skip_b -= skip;
                m.b[0].extend(&o[0][skip..]);
                m.b[1].extend(&o[1][skip..]);
            }
        }
        self.mix_emit();
    }

    /// The outgoing song ran out during the mix: flush what its resampler holds.
    fn end_outgoing(&mut self) {
        if let Some(mut lane) = self.lane.take() {
            let mut o = [Vec::new(), Vec::new()];
            lane.drain(&mut o);
            self.write(&o[0], &o[1]);
        } else {
            self.drain_resampler();
        }
        if let Some(m) = self.mix.as_mut() {
            m.out_ended = true;
        }
    }

    /// Mix the frames both sides have ready and write them out.
    fn mix_emit(&mut self) {
        let Some(m) = self.mix.as_mut() else { return };
        // A side that has ended contributes silence.
        if m.out_ended && m.a[0].len() < m.b[0].len() {
            let n = m.b[0].len() - m.a[0].len();
            m.a[0].extend(std::iter::repeat_n(0.0, n));
            m.a[1].extend(std::iter::repeat_n(0.0, n));
        }
        if m.in_ended && m.b[0].len() < m.a[0].len() {
            let n = m.a[0].len() - m.b[0].len();
            m.b[0].extend(std::iter::repeat_n(0.0, n));
            m.b[1].extend(std::iter::repeat_n(0.0, n));
        }
        if m.out_ended && m.in_ended && m.a[0].is_empty() {
            return self.finish_mix();
        }
        let n = m.a[0].len().min(m.b[0].len());
        let (mut l, mut r) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let mut switch_at = None;
        for _ in 0..n {
            if m.mixer.finished() {
                break;
            }
            let a = (m.a[0].pop_front().unwrap(), m.a[1].pop_front().unwrap());
            let b = (m.b[0].pop_front().unwrap(), m.b[1].pop_front().unwrap());
            #[allow(unused_mut)]
            let (mut x, mut y) = m.mixer.frame(a, b);
            #[cfg(test)]
            match tests::SOLO.load(Ordering::Relaxed) {
                1 => (x, y) = a,
                2 => (x, y) = b,
                _ => {}
            }
            l.push(x);
            r.push(y);
            if !m.switched && switch_at.is_none() && m.mixer.past_half() {
                switch_at = Some(l.len());
            }
        }
        let finished = m.mixer.finished();
        match switch_at {
            Some(k) => {
                self.ring_write(&l[..k], &r[..k]);
                self.switch_to_incoming();
                self.ring_write(&l[k..], &r[k..]);
            }
            None => self.ring_write(&l, &r),
        }
        if finished {
            self.finish_mix();
        }
    }

    /// Halfway through a mix: the incoming song is now the one playing.
    fn switch_to_incoming(&mut self) {
        let Some(m) = self.mix.as_mut() else { return };
        m.switched = true;
        let buffered = m.b[0].len() as f64 * m.lane.speed_now() / self.out_rate as f64;
        let pos = (m.inc.pos() - m.lane.lag() - buffered).max(0.0);
        let id = m.inc.item.clone();
        *self.sh.pending.lock().unwrap() = None;
        self.push_boundary(id, pos);
    }

    /// The mix is over: the incoming song carries on alone, gliding back to normal speed.
    fn finish_mix(&mut self) {
        let Some(mut m) = self.mix.take() else { return };
        if !m.switched {
            *self.sh.pending.lock().unwrap() = None;
            let pos = (m.inc.pos() - m.lane.lag()).max(0.0);
            self.push_boundary(m.inc.item.clone(), pos);
        }
        // Whatever the outgoing side had left goes; so does its resampler state.
        self.rs = None;
        self.rs_in = [Vec::new(), Vec::new()];
        // The incoming frames already decoded, untouched now the mix is done.
        let l: Vec<f32> = m.b[0].drain(..).collect();
        let r: Vec<f32> = m.b[1].drain(..).collect();
        self.ring_write(&l, &r);
        m.lane.glide_to(1.0, 16.0);
        self.resync_at = self.written.max(1);
        let ended = m.in_ended;
        self.cur = Some(m.inc);
        self.lane = Some(m.lane);
        if ended {
            self.cur = None;
            self.lane = None;
            self.advance();
        }
    }

    /// Stop a mix early (skip, seek, load). Returns the incoming song if it
    /// never became audible, so it can go back to the queue.
    pub(super) fn cancel_mix(&mut self) -> Option<QItem> {
        let m = self.mix.take()?;
        *self.sh.pending.lock().unwrap() = None;
        if m.switched {
            self.cur = Some(m.inc);
            self.lane = Some(m.lane);
            None
        } else {
            Some(m.inc.item)
        }
    }
}
