// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn hello(addr: SocketAddr, token: &str) -> (Socket, Value) {
    let mut phone = Socket::open(addr);
    phone.send(json!({"t":"hello","v":1,"token":token}));
    let answer = phone.until(|packet| packet["t"] == "welcome" || packet["t"] == "denied");
    (phone, answer)
}

#[test]
fn f0772_a_new_hub_accepts_only_the_devices_it_was_given() {
    let mut first = RemoteHub::default();
    first.remember(Vec::new());
    let addr = first.start(0).unwrap();
    let welcome = Socket::open(addr).pair(&first);
    assert_eq!(welcome["keep"], true);
    let token = welcome["token"].as_str().unwrap();
    let saved = first.trusted();
    first.stop();

    let mut given = RemoteHub::default();
    given.remember(saved);
    let addr = given.start(0).unwrap();
    let revision = given.trust_revision();
    let (mut phone, answer) = hello(addr, token);
    assert_eq!(answer["id"], welcome["id"]);
    assert_eq!(given.trust_revision(), revision, "nothing new to save");
    assert!(given.revoke(welcome["id"].as_str().unwrap()));
    assert_ne!(given.trust_revision(), revision);
    let denied = phone.until(|packet| packet["t"] == "denied");
    assert_eq!(denied["why"], "forgotten");
    assert_eq!(hello(addr, token).1["why"], "forgotten");

    let mut other = RemoteHub::default();
    let addr = other.start(0).unwrap();
    assert_eq!(hello(addr, token).1["why"], "forgotten");
    let welcome = Socket::open(addr).pair(&other);
    assert!(welcome.get("keep").is_none());
}

#[test]
fn f0772_the_older_connection_of_one_phone_is_told_it_was_replaced() {
    let mut hub = RemoteHub::default();
    let addr = hub.start(0).unwrap();
    let mut older = Socket::open(addr);
    let welcome = older.pair(&hub);
    let (mut newer, answer) = hello(addr, welcome["token"].as_str().unwrap());
    assert_eq!(answer["id"], welcome["id"]);
    let denied = older.until(|packet| packet["t"] == "denied");
    assert_eq!(denied["why"], "replaced");
    newer.received();
    await_client_count(&hub, 1);
}
