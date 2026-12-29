/* The echo filter of Speex, unchanged, and a look at its inside for the tests in src/echo.rs. */
#include "mdf.c"

/* The high-pass that the filter puts on the microphone, for a part of the sound. The same as
   filter_dc_notch16, which only takes whole numbers. */
void brmble_echo_notch(const SpeexEchoState *st, float *memory, const float *in, float *out)
{
   float radius = st->notch_radius;
   float den2 = radius*radius + .7*(1-radius)*(1-radius);
   for (int i=0;i<st->frame_size;i++)
   {
      float vout = memory[0] + in[i];
      memory[0] = memory[1] + 2*(-in[i] + radius*vout);
      memory[1] = in[i] - den2*vout;
      out[i] = radius*vout;
   }
}

/* Takes the high-pass off the microphone: with this radius it lets everything pass. For the test of our port,
   which has none. */
void brmble_echo_no_notch(SpeexEchoState *st)
{
   st->notch_radius = 1;
}

/* How many numbers brmble_echo_keep writes. */
int brmble_echo_size(const SpeexEchoState *st)
{
   return 2*st->window_size*st->M*st->C*st->K;
}

/* Keeps what the filter has learned: that of the background and that of the foreground. */
void brmble_echo_keep(const SpeexEchoState *st, float *kept)
{
   int half = brmble_echo_size(st)/2;
   for (int i=0;i<half;i++)
   {
      kept[i] = st->W[i];
      kept[half+i] = st->foreground[i];
   }
}

/* A deliberate fault: only this part of what it learned since then counts. */
void brmble_echo_learn_less(SpeexEchoState *st, const float *kept, float part)
{
   int half = brmble_echo_size(st)/2;
   for (int i=0;i<half;i++)
   {
      st->W[i] = kept[i] + part*(st->W[i]-kept[i]);
      st->foreground[i] = kept[half+i] + part*(st->foreground[i]-kept[half+i]);
   }
}

/* A deliberate fault: the next block teaches it at full speed, whoever talks, and that counts at once. */
void brmble_echo_learn_all(SpeexEchoState *st)
{
   for (int i=0;i<=st->frame_size;i++)
      st->power_1[i] = .5f/(st->power[i]+10);
   for (int i=0;i<brmble_echo_size(st)/2;i++)
      st->foreground[i] = st->W[i];
}
