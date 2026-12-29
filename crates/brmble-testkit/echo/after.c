/* The preprocessor of Speex, unchanged, and a way to use its decisions on a part of the sound. */
#include "preprocess.c"

/* How many numbers brmble_after_part remembers. */
int brmble_after_size(const SpeexPreprocessState *st)
{
   return 2*(2*st->ps_size - st->frame_size);
}

/* Puts a part of the last block through the gains of the last speex_preprocess_run. As that does it, but
   without rounding. `power` is a deliberate fault: with 2 every gain counts twice, in dB. `whole` is for the
   check with everything: with the automatic gain, which the parts do without. */
void brmble_after_part(SpeexPreprocessState *st, float *memory, const float *in, float *out, float power, int whole)
{
   int N = st->ps_size;
   int N3 = 2*N - st->frame_size;
   int N4 = st->frame_size - N3;
   float *inbuf = memory, *outbuf = memory + N3;
   float *frame = st->frame, *ft = st->ft;
   for (int i=0;i<N3;i++)
      frame[i] = inbuf[i];
   for (int i=0;i<st->frame_size;i++)
      frame[N3+i] = in[i];
   for (int i=0;i<N3;i++)
      inbuf[i] = in[N4+i];
   for (int i=0;i<2*N;i++)
      frame[i] *= st->window[i];
   spx_fft(st->fft_lookup, frame, ft);
   for (int i=1;i<N;i++)
   {
      float gain = power == 1 ? st->gain2[i] : powf(st->gain2[i], power);
      ft[2*i-1] *= gain;
      ft[2*i] *= gain;
   }
   ft[0] *= power == 1 ? st->gain2[0] : powf(st->gain2[0], power);
   ft[2*N-1] *= power == 1 ? st->gain2[N-1] : powf(st->gain2[N-1], power);
   if (whole && st->agc_enabled)
      for (int i=0;i<2*N;i++)
         ft[i] *= st->agc_gain;
   spx_ifft(st->fft_lookup, ft, frame);
   if (whole && st->agc_enabled)
   {
      float loudest = 0;
      for (int i=0;i<2*N;i++)
         loudest = fmaxf(loudest, fabsf(frame[i]));
      if (loudest > 28000.f)
         for (int i=0;i<2*N;i++)
            frame[i] *= 28000.f/loudest;
   }
   for (int i=0;i<2*N;i++)
      frame[i] *= st->window[i];
   for (int i=0;i<N3;i++)
      out[i] = outbuf[i] + frame[i];
   for (int i=0;i<N4;i++)
      out[N3+i] = frame[N3+i];
   for (int i=0;i<N3;i++)
      outbuf[i] = frame[st->frame_size+i];
}
