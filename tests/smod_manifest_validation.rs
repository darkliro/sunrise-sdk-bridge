use sunrise_mod_package::Manifest;

#[test]
fn repository_manifest_is_valid() {
    let manifest = Manifest::parse_detailed(include_str!("../sunrise-mod.toml"))
        .expect("root sunrise-mod.toml must parse");
    assert_eq!(manifest.id, "sunrise_sdk_bridge");
    assert_eq!(manifest.api, "0.2");
}

#[test]
fn starter_template_manifest_is_valid() {
    let manifest =
        Manifest::parse_detailed(include_str!("../templates/plugin-starter/sunrise-mod.toml"))
            .expect("templates/plugin-starter/sunrise-mod.toml must parse");
    assert_eq!(manifest.id, "plugin_starter");
    assert_eq!(manifest.api, "0.2");
    let native = manifest.native.expect("starter declares [native]");
    assert_eq!(native.game, "26.3");
    assert_eq!(native.sunrise.len(), 40);
    assert!(
        native
            .sunrise
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
}
