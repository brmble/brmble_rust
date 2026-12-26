//! plc IN48kMono.wav LOST.txt OUTPREFIX : run several loss strategies on one trace.
use opusic_sys::*;
use std::ptr::{null, null_mut};

const F: usize = 960; // 20 ms

struct Cfg {
    name: &'static str,
    app: i32,
    bitrate: i32,
    vbr: i32,
    fec: i32,
    loss_perc: i32,
    dred: i32,       // encoder redundancy, units of 10 ms
    dec_complexity: i32,
    use_fec: bool,
    use_dred: bool,
    look: usize, // packets of look-ahead available from the jitter buffer
}

unsafe fn run(c: &Cfg, pcm: &[f32], lost: &[bool]) -> (Vec<f32>, usize) {
    let mut e = 0;
    let enc = opus_encoder_create(48000, 1, c.app, &mut e);
    assert_eq!(e, 0);
    opus_encoder_ctl(enc, OPUS_SET_VBR_REQUEST, c.vbr);
    opus_encoder_ctl(enc, OPUS_SET_BITRATE_REQUEST, c.bitrate);
    opus_encoder_ctl(enc, OPUS_SET_INBAND_FEC_REQUEST, c.fec);
    opus_encoder_ctl(enc, OPUS_SET_PACKET_LOSS_PERC_REQUEST, c.loss_perc);
    let r = opus_encoder_ctl(enc, OPUS_SET_DRED_DURATION_REQUEST, c.dred);
    assert_eq!(r, 0, "DRED not compiled in");
    let mut pk: Vec<Vec<u8>> = vec![];
    for f in pcm.chunks_exact(F) {
        let mut b = vec![0u8; 960];
        let n = opus_encode_float(enc, f.as_ptr(), F as i32, b.as_mut_ptr(), 960);
        assert!(n > 0, "encode {n}");
        b.truncate(n as usize);
        pk.push(b);
    }
    let bytes = pk.iter().map(|p| p.len()).sum();
    let dec = opus_decoder_create(48000, 1, &mut e);
    opus_decoder_ctl(dec, OPUS_SET_COMPLEXITY_REQUEST, c.dec_complexity);
    let dd = opus_dred_decoder_create(&mut e);
    opus_dred_decoder_ctl(dd, OPUS_SET_COMPLEXITY_REQUEST, c.dec_complexity);
    let dred = opus_dred_alloc(&mut e);
    let mut out = vec![0f32; pk.len() * F];
    for i in 0..pk.len() {
        let o = out[i * F..].as_mut_ptr();
        let l = lost.get(i).copied().unwrap_or(false);
        if !l {
            opus_decode_float(dec, pk[i].as_ptr(), pk[i].len() as i32, o, F as i32, 0);
            continue;
        }
        // Next received packet within the 20 ms look-ahead a jitter buffer usually has.
        let next = (i + 1..=i + c.look).find(|&n| n < pk.len() && !lost.get(n).copied().unwrap_or(false));
        if let (true, Some(n)) = (c.use_dred, next) {
            let mut end = 0;
            let got = opus_dred_parse(dd, dred, pk[n].as_ptr(), pk[n].len() as i32, 48000, 48000, &mut end, 0);
            if got >= ((n - i) * F) as i32 {
                let r = opus_decoder_dred_decode_float(dec, dred, ((n - i) * F) as i32, o, F as i32);
                if r == F as i32 {
                    continue;
                }
            }
        }
        if let (true, Some(n)) = (c.use_fec, next.filter(|&n| n == i + 1)) {
            if opus_decode_float(dec, pk[n].as_ptr(), pk[n].len() as i32, o, F as i32, 1) > 0 {
                continue;
            }
        }
        opus_decode_float(dec, null(), 0, o, F as i32, 0);
    }
    opus_decoder_destroy(dec);
    opus_encoder_destroy(enc);
    let _ = null_mut::<u8>();
    (out, bytes)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut r = hound::WavReader::open(&a[1]).unwrap();
    let pcm: Vec<f32> = r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
    let lost: Vec<bool> = std::fs::read_to_string(&a[2]).unwrap().split_whitespace().map(|s| s == "1").collect();
    let base = |name| Cfg { name, app: OPUS_APPLICATION_AUDIO, bitrate: 40000, vbr: 0, fec: 0, loss_perc: 0, dred: 0, dec_complexity: 0, use_fec: false, use_dred: false, look: 1 };
    // Decoder complexity 5 is deep PLC alone. 6 adds LACE, 7 and higher NoLACE, which also
    // changes speech without loss. So the complexity 10 rows are a combination.
    // Mumble uses RESTRICTED_LOWDELAY from 64 kb/s, not AUDIO.
    let cfgs = [
        base("mumble"),
        Cfg { dec_complexity: 5, ..base("deepplc_c5") },
        Cfg { fec: 1, loss_perc: 20, use_fec: true, ..base("fec_plain") },
        Cfg { fec: 1, loss_perc: 20, use_fec: true, dec_complexity: 5, ..base("fec_deepplc_c5") },
        Cfg { app: OPUS_APPLICATION_RESTRICTED_LOWDELAY, bitrate: 64000, ..base("mumble64_lowdelay") },
        Cfg { dec_complexity: 10, ..base("deepplc") },
        Cfg { fec: 1, loss_perc: 20, use_fec: true, dec_complexity: 10, ..base("fec_deepplc") },
        Cfg { bitrate: 64000, loss_perc: 20, dred: 50, ..base("dred64_to_mumble") },
        Cfg { bitrate: 64000, loss_perc: 20, dred: 50, use_dred: true, dec_complexity: 10, ..base("dred64") },
        Cfg { loss_perc: 20, dred: 50, use_dred: true, dec_complexity: 10, ..base("dred40") },
        Cfg { bitrate: 64000, loss_perc: 20, dred: 50, use_dred: true, dec_complexity: 10, look: 4, ..base("dred64_look80ms") },
        Cfg { bitrate: 64000, ..base("mumble64") },
    ];
    let v = unsafe { std::ffi::CStr::from_ptr(opus_get_version_string()).to_str().unwrap() };
    println!("{v} frames={} lost={}", pcm.len() / F, lost.iter().filter(|x| **x).count());
    for c in &cfgs {
        let t = std::time::Instant::now();
        let (o, b) = unsafe { run(c, &pcm, &lost) };
        let secs = pcm.len() as f64 / 48000.0;
        println!("{:18} kbps={:.1} cpu={:.2}%", c.name, b as f64 * 8.0 / secs / 1000.0, t.elapsed().as_secs_f64() / secs * 100.0);
        let spec = hound::WavSpec { channels: 1, sample_rate: 48000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(format!("{}_{}.wav", a[3], c.name), spec).unwrap();
        for s in o { w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16).unwrap(); }
        w.finalize().unwrap();
    }
}
