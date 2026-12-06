//! Players swap custom vehicles and skins through a real server.

use gamedata::model::vehicle::Showroom;
use gamedata::model::Img;
use gamedata::{shared, skins, vehicle_mods, GameInstall};
use server::{start, ServerConfig};
use std::fs;
use std::io::Write;

#[test]
fn players_get_each_others_mods() {
    let Some(game) = GameInstall::guess().map(GameInstall::new) else { return };
    let (Ok(mut room), Ok(list)) = (Showroom::open(&game), game.vehicles()) else { return };
    let port = 47_801;
    let tmp = std::env::temp_dir().join(format!("sa-coop-share-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let cfg = || ServerConfig { port, master: false, data_dir: tmp.join("server"), game_dir: None, ..Default::default() };
    let addr = format!("127.0.0.1:{port}");
    let (a, b) = (tmp.join("a"), tmp.join("b"));
    for r in [&a, &b] {
        fs::create_dir_all(r.join("data")).unwrap();
        fs::write(r.join("data/gta.dat"), "IMG MODELS\\CUTSCENE.IMG\r\n").unwrap();
    }
    let sync = |root, owner: char, name| shared::sync(root, &list, &addr, &owner.to_string().repeat(32), name, &|_| ());

    // nothing listening
    assert!(sync(&a, 'a', "Alice").is_err());
    let mut server = start(cfg()).unwrap();

    // Alice has a car and a skin
    let bullet = list.iter().find(|v| v.name == "bullet").unwrap();
    let (dff, txd) = room.files(bullet).unwrap();
    let dir = a.join(vehicle_mods::DIR).join("My Car");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("elegy.dff"), &dff).unwrap();
    fs::write(dir.join("elegy.txd"), &txd).unwrap();
    fs::write(dir.join("elegy2.txd"), &txd).unwrap();
    let mut img = Img::open(&game.root.join("models/gta3.img")).unwrap();
    fs::create_dir_all(a.join(skins::SKINS_DIR)).unwrap();
    fs::write(a.join(skins::SKINS_DIR).join("Hero.dff"), img.read("bmydj.dff").unwrap()).unwrap();
    fs::write(a.join(skins::SKINS_DIR).join("Hero.txd"), img.read("bmydj.txd").unwrap()).unwrap();
    let o = sync(&a, 'a', "Alice").unwrap();
    assert_eq!((o.sent, o.total), (4, 0)); // the paint job is the same file as the textures
    assert_eq!(sync(&a, 'a', "Alice").unwrap().sent, 0, "sent again");

    // Bob gets both, even after the server restarts
    server.stop();
    let mut server = start(cfg()).unwrap();
    let o = sync(&b, 'b', "Bob").unwrap();
    assert_eq!((o.total, o.new.len()), (2, 2));
    shared::rebuild(&b, &list).unwrap();
    let mut got = Img::open(&b.join(vehicle_mods::IMG)).unwrap();
    assert!(got.read("elegy.dff").unwrap().starts_with(&dff) && got.has("elegy.txd") && got.has("elegy2.txd"));
    assert_eq!(skins::installed(&b), [("Hero".to_string(), skins::internal_name("Hero"))]);
    let mods = vehicle_mods::scan(&b, &list);
    assert_eq!(mods[0].shared_by.as_deref(), Some("Alice"));
    assert!(mods[0].usable(), "{:?}", mods[0]);
    // and has nothing to fetch next time, or to pass off as his own
    let o = sync(&b, 'b', "Bob").unwrap();
    assert_eq!((o.sent, o.new.len(), o.total), (0, 0, 2));

    // Bob can refuse one, and it stays refused
    let mut mods = vehicle_mods::scan(&b, &list);
    mods[0].enabled = false;
    vehicle_mods::apply(&b, &mods, &list).unwrap();
    sync(&b, 'b', "Bob").unwrap();
    shared::rebuild(&b, &list).unwrap();
    assert!(!b.join(vehicle_mods::IMG).exists());

    // Alice takes the car away
    fs::remove_dir_all(&dir).unwrap();
    sync(&a, 'a', "Alice").unwrap();
    assert_eq!(sync(&b, 'b', "Bob").unwrap().total, 1);
    assert!(vehicle_mods::scan(&b, &list).is_empty());

    // rubbish doesn't upset the server
    let mut s = std::net::TcpStream::connect(&addr).unwrap();
    s.write_all(&[0xFF; 64]).unwrap();
    assert_eq!(sync(&b, 'b', "Bob").unwrap().total, 1);
    server.stop();
    fs::remove_dir_all(&tmp).unwrap();
}
