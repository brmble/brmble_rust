use wasapi::*;
fn main() {
    let _ = initialize_mta();
    let en = DeviceEnumerator::new().unwrap();
    for d in [Direction::Render, Direction::Capture] {
        let Ok(dev) = en.get_default_device(d) else { println!("no device"); continue };
        let c = dev.get_iaudioclient().unwrap();
        let f = c.get_mixformat().unwrap();
        println!("{:?} {} Hz {} ch period {:?}", d, f.get_samplespersec(), f.get_nchannels(), c.get_shared_mode_engine_period(&f).map(|p| (p.default, p.fundamental, p.min, p.max)));
        println!("  device period (100ns) {:?}", c.get_device_period());
    }
}
