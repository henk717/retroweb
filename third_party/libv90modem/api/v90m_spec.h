/* libv90modem: the start-up spectrogram (v90m_spec_*, include/v90modem.h),
 * what the modem's API layer (api/v90modem.c) calls to feed the
 * spectrograms attached to a modem. Never installed; not part of the API. */
#ifndef V90M_SPEC_H
#define V90M_SPEC_H
#include <stdint.h>
#include "../include/v90modem.h"

/* n samples at call time t0 (the modem's sample clock, 8 a ms) into s:
 * v90m_spec_put's, and start_ms from t0 when s has taken no sample yet.
 * s must not be NULL */
void v90m__spec_feed(v90m_spec_t *s, const int16_t *pcm, unsigned n, uint32_t t0);

#endif
