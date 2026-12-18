// C interface to Signalsmith Stretch for src/stretch.rs (planar float buffers).
#include "signalsmith-stretch.h"

using Stretch = signalsmith::stretch::SignalsmithStretch<float>;

extern "C" {

Stretch *jb_stretch_new(int channels, float rate) {
    auto *s = new Stretch();
    s->presetDefault(channels, rate);
    return s;
}

void jb_stretch_free(Stretch *s) { delete s; }

int jb_stretch_input_latency(const Stretch *s) { return s->inputLatency(); }

int jb_stretch_output_latency(const Stretch *s) { return s->outputLatency(); }

void jb_stretch_process(Stretch *s, const float *const *in, int in_len, float *const *out, int out_len) {
    s->process(in, in_len, out, out_len);
}

void jb_stretch_flush(Stretch *s, float *const *out, int out_len) { s->flush(out, out_len); }

}
