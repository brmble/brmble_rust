//! Decoder cost per 10 ms frame: plain decode vs concealment, by decoder complexity.
use opusic_sys::*;
use std::ptr::null;
use std::time::Instant;

const F: usize = 480; // 10 ms

fn stats(name: &str, v: &mut Vec<f64>) {
    if v.is_empty() {
        return;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    let p = |q: f64| v[((v.len() - 1) as f64 * q) as usize];
    println!(
        "  {name:<8} n={:<6} mean={:>6.1} p50={:>6.1} p99={:>6.1} max={:>7.1} us",
        v.len(),
        mean,
        p(0.5),
        p(0.99),
        v[v.len() - 1]
    );
}

unsafe fn run(pcm: &[f32], fec: i32, cx: i32) {
    let mut e = 0;
    let enc = opus_encoder_create(48000, 1, OPUS_APPLICATION_AUDIO, &mut e);
    opus_encoder_ctl(enc, OPUS_SET_VBR_REQUEST, 0);
    opus_encoder_ctl(enc, OPUS_SET_BITRATE_REQUEST, 40000);
    opus_encoder_ctl(enc, OPUS_SET_INBAND_FEC_REQUEST, fec);
    opus_encoder_ctl(enc, OPUS_SET_PACKET_LOSS_PERC_REQUEST, if fec > 0 { 15 } else { 0 });
    let mut pk: Vec<Vec<u8>> = vec![];
    let mut modes = [0usize; 3];
    let mut enc_t = vec![];
    for f in pcm.chunks_exact(F) {
        let mut b = vec![0u8; 960];
        let t = Instant::now();
        let n = opus_encode_float(enc, f.as_ptr(), F as i32, b.as_mut_ptr(), 960);
        enc_t.push(t.elapsed().as_secs_f64() * 1e6);
        assert!(n > 0);
        b.truncate(n as usize);
        // TOC config: 0-11 SILK, 12-15 hybrid, 16-31 CELT
        let c = b[0] >> 3;
        modes[if c < 12 { 0 } else if c < 16 { 1 } else { 2 }] += 1;
        pk.push(b);
    }
    println!("fec={fec} dec_complexity={cx} packets: silk={} hybrid={} celt={}", modes[0], modes[1], modes[2]);
    stats("encode", &mut enc_t);
    let dec = opus_decoder_create(48000, 1, &mut e);
    opus_decoder_ctl(dec, OPUS_SET_COMPLEXITY_REQUEST, cx);
    let mut out = vec![0f32; F];
    let (mut good, mut plc) = (vec![], vec![]); let mut pos: Vec<Vec<f64>> = vec![vec![]; 6];
    for rep in 0..3 {
        for (i, p) in pk.iter().enumerate() {
            // bursts of 4 lost packets (40 ms) every 40 packets
            let lost = (i + rep) % 40 < 4 && i > 50;
            let t = Instant::now();
            if lost {
                opus_decode_float(dec, null(), 0, out.as_mut_ptr(), F as i32, 0);
            } else {
                opus_decode_float(dec, p.as_ptr(), p.len() as i32, out.as_mut_ptr(), F as i32, 0);
            }
            let us = t.elapsed().as_secs_f64() * 1e6;
            if lost { plc.push(us) } else { good.push(us) }
            let k = (i + rep) % 40; if k < 6 && i > 50 { pos[k].push(us); }
        }
    }
    stats("decode", &mut good);
    stats("conceal", &mut plc);
    for (k, v) in pos.iter_mut().enumerate() { stats(&format!("burst+{k}"), v); }
    opus_decoder_destroy(dec);
    opus_encoder_destroy(enc);
}

fn main() {
    let path = std::env::args().nth(1).expect("wav path");
    let pcm: Vec<f32> = hound::WavReader::open(path)
        .unwrap()
        .samples::<i16>()
        .map(|s| s.unwrap() as f32 / 32768.0)
        .collect();
    unsafe {
        for fec in [0] {
            for cx in [5] {
                run(&pcm, fec, cx);
            }
        }
    }
}
