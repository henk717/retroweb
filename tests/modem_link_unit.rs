// Exercise the production scheduler without an APE toolchain.
mod throttle {
 #[derive(Clone,Copy,Debug)] pub enum ModemProfile {Unlimited,Isdn128k,V90_56k,V34_33k,V34_28k,V32_14k,Bell9600}
}
#[path="../src/modem_secret.rs"] mod modem_secret;
#[path="../src/modem_link.rs"] mod modem_link;

#[test]
fn every_profile_variant_maps_to_its_documented_link() {
    // for_modem matches on the whole enum, so a new profile that is missing from
    // its table would not even compile; this pins what each line rate means.
    use modem_link::LinkProfile;
    use throttle::ModemProfile::*;
    let table = [
        (Isdn128k, 128000u32, 128000u32, 12u32, 2u32, 0u32),
        (V90_56k, 32000, 46400, 45, 6, 50),
        (V34_33k, 32800, 32800, 48, 7, 50),
        (V34_28k, 28000, 28000, 50, 8, 50),
        (V32_14k, 14000, 14000, 55, 9, 50),
        (Bell9600, 9200, 9200, 60, 10, 50),
    ];
    for (profile, up, down, one_way, jitter, retry) in table {
        let p = LinkProfile::for_modem(profile).unwrap_or_else(|| panic!("{profile:?} must be shaped"));
        assert_eq!((p.up_bps, p.down_bps), (up, down), "{profile:?} payload rate");
        assert_eq!((p.one_way_ms, p.jitter_ms), (one_way, jitter), "{profile:?} latency");
        assert_eq!(p.retry_per_10000, retry, "{profile:?} corrected-error stalls");
    }
    assert!(LinkProfile::for_modem(Unlimited).is_none(), "an unlimited profile is not shaped at all");
    for w in table.windows(2) {
        assert!(w[0].3 <= w[1].3, "a slower line must not answer faster");
    }
}
