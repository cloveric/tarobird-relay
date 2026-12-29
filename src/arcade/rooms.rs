//! The room table. No I/O and no waiting here: every change happens under one
//! lock and in one step, which is what makes `rotate` free of races.
use super::{
    Settings,
    limit::Bucket,
    pair::End,
    wire::{Body, FromHost, Refusal, Reply, RoomId, Token},
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    net::IpAddr,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};

/// Encoded frames for one control connection. Dropping it ends the connection
/// once everything queued has been written.
pub type Outbox = mpsc::Sender<String>;
pub const QUEUE: usize = 64;
/// Frames one guest may exchange with the host, per direction.
const LETTERS: u16 = 128;

/// Identifies a host connection. Outdated once another one resumed the room.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HostKey {
    pub room: u64,
    conn: u64,
}
struct Host {
    conn: u64,
    outbox: Outbox,
}
struct Guest {
    source: IpAddr,
    outbox: Outbox,
    sent: u16,
    received: u16,
}
/// Both players were told to connect. Dropping `_cut` calls it off.
struct Invitation {
    _cut: oneshot::Sender<()>,
    tokens: [Token; 2],
}
struct Play {
    guest: u32,
    _cut: oneshot::Sender<()>,
}
struct Room {
    id: RoomId,
    epoch: u32,
    token: Token,
    source: IpAddr,
    host: Option<Host>,
    /// When the host connection was lost.
    away: Instant,
    /// Since when nobody has been playing.
    idle: Instant,
    guests: BTreeMap<u32, Guest>,
    next_guest: u32,
    invitations: BTreeMap<u32, Invitation>,
    play: Option<Play>,
    rotations: Bucket,
}
impl Room {
    fn tell(&mut self, frame: Reply, now: Instant) {
        if let Some(host) = &self.host
            && host.outbox.try_send(frame.line()).is_err()
        {
            // A host that stopped reading is a lost host. It can resume.
            self.host = None;
            self.away = now;
            self.dismiss("host_away");
        }
    }
    fn dismiss(&mut self, reason: &'static str) {
        for guest in std::mem::take(&mut self.guests).into_values() {
            let _ = guest.outbox.try_send(Reply::Closed { reason }.line());
        }
    }
}

/// What the task joining two data connections needs.
pub struct Meeting {
    pub room: u64,
    pub guest: u32,
    pub ends: [oneshot::Receiver<End>; 2],
    pub cut: oneshot::Receiver<()>,
}

pub struct Rooms {
    settings: Settings,
    rooms: HashMap<u64, Room>,
    ids: HashMap<RoomId, u64>,
    /// Released ids rest for a while, so an old invitation cannot reach strangers.
    resting: VecDeque<(Instant, RoomId)>,
    seats: HashMap<Token, oneshot::Sender<End>>,
    serial: u64,
    pub opened: u64,
}
impl Rooms {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            rooms: HashMap::new(),
            ids: HashMap::new(),
            resting: VecDeque::new(),
            seats: HashMap::new(),
            serial: 0,
            opened: 0,
        }
    }
    fn next(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }
    fn free_id(&self) -> RoomId {
        loop {
            // At most 4096 live and 4096 resting out of 29,791 ids.
            let id = RoomId::random();
            if !self.ids.contains_key(&id) && !self.resting.iter().any(|(_, r)| *r == id) {
                return id;
            }
        }
    }
    fn rest(&mut self, id: RoomId, now: Instant) {
        self.ids.remove(&id);
        if self.resting.len() == 4096 {
            self.resting.pop_front();
        }
        self.resting.push_back((now, id));
    }
    fn revoke(seats: &mut HashMap<Token, oneshot::Sender<End>>, invitation: Invitation) {
        for token in invitation.tokens {
            seats.remove(&token);
        }
    }
    fn hosted(&mut self, key: HostKey) -> Option<&mut Room> {
        let room = self.rooms.get_mut(&key.room)?;
        (room.host.as_ref()?.conn == key.conn).then_some(room)
    }

    pub fn open(
        &mut self,
        source: IpAddr,
        outbox: Outbox,
        now: Instant,
    ) -> Result<HostKey, Refusal> {
        let own = self.rooms.values().filter(|r| r.source == source).count();
        if own >= self.settings.rooms_per_source {
            return Err(Refusal::new("quota"));
        }
        if self.rooms.len() >= self.settings.max_rooms {
            return Err(Refusal::later("full", 60));
        }
        let (serial, conn, id) = (self.next(), self.next(), self.free_id());
        let mut room = Room {
            id,
            epoch: 1,
            token: Token::random(),
            source,
            host: Some(Host { conn, outbox }),
            away: now,
            idle: now,
            guests: BTreeMap::new(),
            next_guest: 1,
            invitations: BTreeMap::new(),
            play: None,
            rotations: Bucket::new(10., 0.1, now),
        };
        room.tell(self.settings.opened(id, 1, room.token), now);
        self.ids.insert(id, serial);
        self.rooms.insert(serial, room);
        self.opened += 1;
        Ok(HostKey { room: serial, conn })
    }

    /// The newest connection wins, even if the old one still looks alive.
    pub fn resume(
        &mut self,
        token: &Token,
        outbox: Outbox,
        now: Instant,
    ) -> Result<HostKey, Refusal> {
        let conn = self.next();
        let (serial, room) = self
            .rooms
            .iter_mut()
            .find(|(_, r)| r.token.matches(token))
            .ok_or(Refusal::new("no_room"))?;
        room.tell(Reply::Closed { reason: "replaced" }, now);
        room.dismiss("host_away");
        for (_, i) in std::mem::take(&mut room.invitations) {
            Self::revoke(&mut self.seats, i);
        }
        room.host = Some(Host { conn, outbox });
        let opened = self.settings.opened(room.id, room.epoch, room.token);
        room.tell(opened, now);
        Ok(HostKey {
            room: *serial,
            conn,
        })
    }

    /// The host connection ended. The room and a running game stay for a while.
    pub fn away(&mut self, key: HostKey, now: Instant) {
        if let Some(room) = self.hosted(key) {
            room.host = None;
            room.away = now;
            room.dismiss("host_away");
            for (_, i) in std::mem::take(&mut room.invitations) {
                Self::revoke(&mut self.seats, i);
            }
        }
    }

    fn remove(&mut self, serial: u64, host: &'static str, guests: &'static str, now: Instant) {
        let Some(mut room) = self.rooms.remove(&serial) else {
            return;
        };
        self.rest(room.id, now);
        room.dismiss(guests);
        room.tell(Reply::Closed { reason: host }, now);
        for (_, i) in room.invitations {
            Self::revoke(&mut self.seats, i);
        }
    }

    /// Frames from a host that lost its room to `resume` or `close` are ignored.
    pub fn host_says(&mut self, key: HostKey, frame: FromHost, now: Instant) -> Option<Meeting> {
        let settings = self.settings;
        self.hosted(key)?;
        let fresh = matches!(frame, FromHost::Rotate { .. }).then(|| self.free_id());
        let room = self.hosted(key)?;
        let missing = |guest| Reply::Error {
            code: "no_guest",
            fatal: false,
            retry: None,
            id: None,
            guest: Some(guest),
        };
        match frame {
            FromHost::Ping => room.tell(Reply::Pong, now),
            FromHost::Msg { guest, body } => {
                let Some(g) = room.guests.get_mut(&guest) else {
                    room.tell(missing(guest), now);
                    return None;
                };
                g.received += 1;
                let line = Reply::Msg {
                    guest: None,
                    body: &body.0,
                }
                .line();
                if g.received > LETTERS || g.outbox.try_send(line).is_err() {
                    room.guests.remove(&guest);
                    room.tell(Reply::Left { guest }, now);
                }
            }
            FromHost::Admit { guest } => {
                let Some(g) = room.guests.remove(&guest) else {
                    room.tell(missing(guest), now);
                    return None;
                };
                let tokens = [Token::random(), Token::random()];
                let expires = settings.meet.as_secs();
                // Nothing follows on the guest's control connection: it closes now.
                let to_guest = Reply::Data {
                    guest: None,
                    token: tokens[1],
                    expires,
                };
                let _ = g.outbox.try_send(to_guest.line());
                let to_host = Reply::Data {
                    guest: Some(guest),
                    token: tokens[0],
                    expires,
                };
                room.tell(to_host, now);
                let (_cut, cut) = oneshot::channel();
                room.invitations.insert(guest, Invitation { _cut, tokens });
                let ends = tokens.map(|token| {
                    let (tx, rx) = oneshot::channel();
                    self.seats.insert(token, tx);
                    rx
                });
                return Some(Meeting {
                    room: key.room,
                    guest,
                    ends,
                    cut,
                });
            }
            FromHost::Drop { guest } => {
                if let Some(g) = room.guests.remove(&guest) {
                    let _ = g
                        .outbox
                        .try_send(Reply::Closed { reason: "dropped" }.line());
                } else if let Some(i) = room.invitations.remove(&guest) {
                    Self::revoke(&mut self.seats, i);
                } else if room.play.as_ref().is_some_and(|p| p.guest == guest) {
                    room.play = None;
                    room.idle = now;
                } else {
                    room.tell(missing(guest), now);
                }
            }
            FromHost::Rotate { id, drop } => {
                let fresh = fresh?;
                if let Err(wait) = room.rotations.take(1., now) {
                    // Not fatal: the old code stays valid.
                    let error = Reply::Error {
                        code: "rate_limited",
                        fatal: false,
                        retry: Some(wait.as_secs() + 1),
                        id: Some(id),
                        guest: None,
                    };
                    room.tell(error, now);
                    return None;
                }
                let old = std::mem::replace(&mut room.id, fresh);
                room.epoch += 1;
                room.idle = now;
                room.dismiss("rotated");
                let called_off = std::mem::take(&mut room.invitations);
                if drop {
                    room.play = None;
                }
                let rotated = Reply::Rotated {
                    id,
                    room: fresh,
                    epoch: room.epoch,
                };
                room.tell(rotated, now);
                for (_, i) in called_off {
                    Self::revoke(&mut self.seats, i);
                }
                self.rest(old, now);
                self.ids.insert(fresh, key.room);
            }
            FromHost::Close => self.remove(key.room, "closed", "host_left", now),
        }
        None
    }

    pub fn knock(
        &mut self,
        id: RoomId,
        source: IpAddr,
        outbox: Outbox,
        now: Instant,
    ) -> Result<(u64, u32), Refusal> {
        let serial = *self.ids.get(&id).ok_or(Refusal::new("no_room"))?;
        let room = self.rooms.get_mut(&serial).expect("ids point to rooms");
        if room.host.is_none() {
            return Err(Refusal::later("host_away", 2));
        }
        // One source cannot occupy the whole waiting line.
        let same = room.guests.values().filter(|g| g.source == source).count();
        if room.guests.len() >= 8 || same >= 2 {
            return Err(Refusal::later("busy", 5));
        }
        let guest = room.next_guest;
        room.next_guest += 1;
        let ringing = Reply::Ringing {
            guest,
            epoch: room.epoch,
        };
        let _ = outbox.try_send(ringing.line());
        room.guests.insert(
            guest,
            Guest {
                source,
                outbox,
                sent: 0,
                received: 0,
            },
        );
        room.tell(Reply::Knock { guest }, now);
        Ok((serial, guest))
    }
    pub fn guest_says(
        &mut self,
        serial: u64,
        guest: u32,
        body: &Body,
        now: Instant,
    ) -> Result<(), Refusal> {
        // Unknown means dropped or admitted a moment ago; that frame is on its way.
        let Some(room) = self.rooms.get_mut(&serial) else {
            return Ok(());
        };
        let Some(g) = room.guests.get_mut(&guest) else {
            return Ok(());
        };
        g.sent += 1;
        if g.sent > LETTERS {
            return Err(Refusal::new("rate_limited"));
        }
        let msg = Reply::Msg {
            guest: Some(guest),
            body: &body.0,
        };
        room.tell(msg, now);
        Ok(())
    }
    pub fn left(&mut self, serial: u64, guest: u32, now: Instant) {
        if let Some(room) = self.rooms.get_mut(&serial)
            && room.guests.remove(&guest).is_some()
        {
            room.tell(Reply::Left { guest }, now);
        }
    }

    /// Every token opens exactly one connection.
    pub fn claim(&mut self, token: &Token) -> Option<oneshot::Sender<End>> {
        self.seats.remove(token)
    }
    /// Both players arrived. False if the host changed its mind meanwhile.
    pub fn paired(&mut self, serial: u64, guest: u32) -> bool {
        let Some(room) = self.rooms.get_mut(&serial) else {
            return false;
        };
        let Some(Invitation { _cut, .. }) = room.invitations.remove(&guest) else {
            return false;
        };
        // Replaces, and thereby cuts, a connection the host has given up on.
        room.play = Some(Play { guest, _cut });
        true
    }
    /// The pair ended or never met. The host hears about it unless it caused it.
    pub fn ended(&mut self, serial: u64, guest: u32, now: Instant) {
        let Some(room) = self.rooms.get_mut(&serial) else {
            return;
        };
        if let Some(i) = room.invitations.remove(&guest) {
            Self::revoke(&mut self.seats, i);
        } else if room.play.as_ref().is_some_and(|p| p.guest == guest) {
            room.play = None;
            room.idle = now;
        } else {
            return;
        }
        room.tell(Reply::Ended { guest }, now);
    }

    pub fn sweep(&mut self, now: Instant) {
        let s = self.settings;
        let gone: Vec<_> = self
            .rooms
            .iter()
            .filter_map(|(serial, r)| {
                if r.host.is_none() && now >= r.away + s.away {
                    return Some((*serial, "host_left"));
                }
                let quiet = r.play.is_none() && r.invitations.is_empty();
                (quiet && now >= r.idle + s.waiting).then_some((*serial, "expired"))
            })
            .collect();
        for (serial, reason) in gone {
            self.remove(serial, reason, reason, now);
        }
        while self
            .resting
            .front()
            .is_some_and(|(at, _)| now >= *at + s.resting)
        {
            self.resting.pop_front();
        }
    }
    /// Rooms, running games, guests waiting for an answer.
    pub fn counts(&self) -> (usize, usize, usize) {
        let playing = self.rooms.values().filter(|r| r.play.is_some()).count();
        let guests = self.rooms.values().map(|r| r.guests.len()).sum();
        (self.rooms.len(), playing, guests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::time::Duration;

    const HOME: &str = "192.0.2.1";
    const AWAY: &str = "192.0.2.2";
    type Inbox = mpsc::Receiver<String>;
    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    fn next(rx: &mut Inbox) -> Value {
        serde_json::from_str(&rx.try_recv().expect("a frame")).unwrap()
    }
    /// Everything was read and the relay hung up.
    fn over(rx: &mut Inbox) -> bool {
        rx.try_recv() == Err(mpsc::error::TryRecvError::Disconnected)
    }
    fn quiet(rx: &mut Inbox) -> bool {
        rx.try_recv() == Err(mpsc::error::TryRecvError::Empty)
    }
    struct Lab {
        rooms: Rooms,
        now: Instant,
    }
    impl Lab {
        fn new() -> Self {
            Self {
                rooms: Rooms::new(Settings::default()),
                now: Instant::now(),
            }
        }
        fn open(&mut self, from: &str) -> (HostKey, Inbox, RoomId, Token) {
            let (tx, mut rx) = mpsc::channel(QUEUE);
            let key = self.rooms.open(ip(from), tx, self.now).unwrap();
            let v = next(&mut rx);
            assert_eq!(
                (v["t"].as_str(), v["epoch"].as_u64()),
                (Some("opened"), Some(1))
            );
            let id = RoomId::parse(v["room"].as_str().unwrap()).unwrap();
            (
                key,
                rx,
                id,
                Token::parse(v["host_token"].as_str().unwrap()).unwrap(),
            )
        }
        fn knock(&mut self, id: RoomId) -> Result<(u64, u32, Inbox), &'static str> {
            let (tx, mut rx) = mpsc::channel(QUEUE);
            let (room, guest) = self
                .rooms
                .knock(id, ip(AWAY), tx, self.now)
                .map_err(|r| r.code)?;
            assert_eq!(next(&mut rx)["t"], "ringing");
            Ok((room, guest, rx))
        }
        fn host(&mut self, key: HostKey, frame: FromHost) -> Option<Meeting> {
            self.rooms.host_says(key, frame, self.now)
        }
        /// Knock, admit and meet.
        fn play(&mut self, key: HostKey, rx: &mut Inbox, id: RoomId) -> (u32, Meeting) {
            let (_, guest, _) = self.knock(id).unwrap();
            let meeting = self.host(key, FromHost::Admit { guest }).unwrap();
            assert_eq!(next(rx)["t"], "knock");
            assert_eq!(next(rx)["t"], "data");
            assert!(self.rooms.paired(key.room, guest));
            (guest, meeting)
        }
    }
    fn cut(m: &mut Meeting) -> bool {
        m.cut.try_recv() == Err(oneshot::error::TryRecvError::Closed)
    }

    #[tokio::test]
    async fn rotate_is_one_step() {
        let mut lab = Lab::new();
        let (key, mut host, old, _) = lab.open(HOME);
        let (playing, mut game) = lab.play(key, &mut host, old);
        let (_, _, mut waiting) = lab.knock(old).unwrap();
        let (_, invited, mut admitted) = lab.knock(old).unwrap();
        let mut called_off = lab.host(key, FromHost::Admit { guest: invited }).unwrap();
        let token = Token::parse(next(&mut admitted)["token"].as_str().unwrap()).unwrap();
        for _ in 0..3 {
            next(&mut host);
        }

        assert!(
            lab.host(key, FromHost::Rotate { id: 7, drop: false })
                .is_none()
        );
        let v = next(&mut host);
        assert_eq!(
            (v["t"].as_str(), v["id"].as_u64()),
            (Some("rotated"), Some(7))
        );
        assert_eq!(v["epoch"], 2);
        let new = RoomId::parse(v["room"].as_str().unwrap()).unwrap();
        assert!(new != old);
        // Whoever used the old code is out, including unused data tokens.
        assert_eq!(next(&mut waiting)["reason"], "rotated");
        assert!(over(&mut waiting));
        assert!(cut(&mut called_off));
        assert!(lab.rooms.claim(&token).is_none());
        assert!(!lab.rooms.paired(key.room, invited));
        assert_eq!(lab.knock(old).err(), Some("no_room"));
        // The running game is not, and the host heard nothing about the old code since.
        assert!(!cut(&mut game));
        assert!(quiet(&mut host));
        assert_eq!(lab.rooms.counts(), (1, 1, 0));
        assert!(lab.knock(new).is_ok());
        next(&mut host);

        // Kick: the same step also ends the game. No separate "ended" is due.
        lab.host(key, FromHost::Rotate { id: 8, drop: true });
        assert!(cut(&mut game));
        assert_eq!(next(&mut host)["epoch"], 3);
        lab.rooms.ended(key.room, playing, lab.now);
        assert!(quiet(&mut host));
        assert_eq!(lab.rooms.counts(), (1, 0, 0));
    }
    #[tokio::test]
    async fn released_ids_rest_before_reuse() {
        let mut lab = Lab::new();
        let (key, mut host, first, _) = lab.open(HOME);
        lab.host(key, FromHost::Rotate { id: 1, drop: false });
        next(&mut host);
        assert!(lab.rooms.resting.iter().any(|(_, id)| *id == first));
        lab.now += Settings::default().resting;
        lab.rooms.sweep(lab.now);
        assert!(lab.rooms.resting.is_empty());
    }
    #[tokio::test]
    async fn too_many_rotations_keep_the_current_code() {
        let mut lab = Lab::new();
        let (key, mut host, _, _) = lab.open(HOME);
        let mut last = Value::Null;
        for id in 0..10 {
            lab.host(key, FromHost::Rotate { id, drop: false });
            last = next(&mut host);
            assert_eq!(last["t"], "rotated");
        }
        lab.host(key, FromHost::Rotate { id: 10, drop: true });
        let v = next(&mut host);
        assert_eq!(
            (v["code"].as_str(), v["fatal"].as_bool()),
            (Some("rate_limited"), Some(false))
        );
        assert_eq!(
            (v["id"].as_u64(), v["retry"].as_u64()),
            (Some(10), Some(11))
        );
        let id = RoomId::parse(last["room"].as_str().unwrap()).unwrap();
        assert!(lab.knock(id).is_ok());
    }
    #[tokio::test]
    async fn letters_reach_only_the_right_people() {
        let mut lab = Lab::new();
        let (key, mut host, id, _) = lab.open(HOME);
        let (room, a, mut ra) = lab.knock(id).unwrap();
        let (_, b, mut rb) = lab.knock(id).unwrap();
        next(&mut host);
        next(&mut host);
        lab.rooms
            .guest_says(room, a, &Body("aa".into()), lab.now)
            .unwrap();
        let v = next(&mut host);
        assert_eq!(
            (v["guest"].as_u64(), v["body"].as_str()),
            (Some(a.into()), Some("aa"))
        );
        lab.host(
            key,
            FromHost::Msg {
                guest: b,
                body: Body("bb".into()),
            },
        );
        let v = next(&mut rb);
        assert_eq!((v["body"].as_str(), v.get("guest")), (Some("bb"), None));
        assert!(quiet(&mut ra));
        // A refused guest hears it and is gone. Others stay.
        lab.host(key, FromHost::Drop { guest: a });
        assert_eq!(next(&mut ra)["reason"], "dropped");
        assert!(over(&mut ra) && quiet(&mut rb));
        lab.host(
            key,
            FromHost::Msg {
                guest: a,
                body: Body("x".into()),
            },
        );
        let v = next(&mut host);
        assert_eq!(
            (v["code"].as_str(), v["fatal"].as_bool()),
            (Some("no_guest"), Some(false))
        );
        // Nobody may use the relay as a chat server.
        for n in 1..=LETTERS + 1 {
            let sent = lab.rooms.guest_says(room, b, &Body("x".into()), lab.now);
            assert_eq!(sent.is_err(), n > LETTERS);
            let _ = host.try_recv();
        }
    }
    #[tokio::test]
    async fn the_newest_host_connection_wins() {
        let mut lab = Lab::new();
        let (old, mut lost, id, token) = lab.open(HOME);
        let (guest, mut game) = lab.play(old, &mut lost, id);
        let (tx, mut host) = mpsc::channel(QUEUE);
        let new = lab.rooms.resume(&token, tx, lab.now).unwrap();
        assert_eq!(next(&mut lost)["reason"], "replaced");
        assert!(over(&mut lost));
        let v = next(&mut host);
        assert_eq!(RoomId::parse(v["room"].as_str().unwrap()).unwrap(), id);
        assert_eq!(v["epoch"], 1);
        // Late frames and the late goodbye of the old connection change nothing.
        lab.host(old, FromHost::Rotate { id: 1, drop: true });
        lab.rooms.away(old, lab.now);
        assert!(lab.knock(id).is_ok());
        assert!(!cut(&mut game));
        next(&mut host);
        lab.rooms.ended(new.room, guest, lab.now);
        assert_eq!(next(&mut host)["t"], "ended");
        assert!(
            lab.rooms
                .resume(&Token::random(), mpsc::channel(1).0, lab.now)
                .is_err()
        );
    }
    #[tokio::test]
    async fn a_lost_host_has_a_minute() {
        let mut lab = Lab::new();
        let (key, mut host, id, token) = lab.open(HOME);
        let (_, mut game) = lab.play(key, &mut host, id);
        let (_, _, mut waiting) = lab.knock(id).unwrap();
        lab.rooms.away(key, lab.now);
        assert_eq!(next(&mut waiting)["reason"], "host_away");
        assert_eq!(lab.knock(id).err(), Some("host_away"));
        lab.now += Duration::from_secs(59);
        lab.rooms.sweep(lab.now);
        assert!(!cut(&mut game));
        let (tx, _rx) = mpsc::channel(QUEUE);
        let key = lab.rooms.resume(&token, tx, lab.now).unwrap();
        lab.rooms.away(key, lab.now);
        lab.now += Duration::from_secs(60);
        lab.rooms.sweep(lab.now);
        assert!(cut(&mut game));
        assert_eq!(lab.knock(id).err(), Some("no_room"));
        assert_eq!(lab.rooms.counts(), (0, 0, 0));
    }
    #[tokio::test]
    async fn a_host_that_stops_reading_is_lost() {
        let mut lab = Lab::new();
        let (key, mut host, id, token) = lab.open(HOME);
        let (_, _, mut guest) = lab.knock(id).unwrap();
        for _ in 0..QUEUE {
            lab.host(key, FromHost::Ping);
        }
        assert_eq!(next(&mut guest)["reason"], "host_away");
        assert_eq!(lab.knock(id).err(), Some("host_away"));
        while host.try_recv().is_ok() {}
        assert!(over(&mut host));
        let (tx, mut host) = mpsc::channel(QUEUE);
        lab.rooms.resume(&token, tx, lab.now).unwrap();
        assert_eq!(next(&mut host)["t"], "opened");
    }
    #[tokio::test]
    async fn only_unused_rooms_expire() {
        let mut lab = Lab::new();
        let (key, mut host, id, _) = lab.open(HOME);
        let (guest, _game) = lab.play(key, &mut host, id);
        let waiting = Settings::default().waiting;
        lab.now += waiting * 3;
        lab.rooms.sweep(lab.now);
        assert!(quiet(&mut host));
        lab.rooms.ended(key.room, guest, lab.now);
        assert_eq!(next(&mut host)["t"], "ended");
        lab.now += waiting - Duration::from_secs(1);
        lab.rooms.sweep(lab.now);
        assert!(quiet(&mut host));
        lab.now += Duration::from_secs(1);
        lab.rooms.sweep(lab.now);
        assert_eq!(next(&mut host)["reason"], "expired");
        assert!(over(&mut host));
    }
    #[tokio::test]
    async fn quotas_hold_and_release() {
        let mut lab = Lab::new();
        let (first, _a, id, _) = lab.open(HOME);
        let _more = [lab.open(HOME), lab.open(HOME)];
        let refused = |lab: &mut Lab, from: &str| {
            lab.rooms
                .open(ip(from), mpsc::channel(1).0, lab.now)
                .unwrap_err()
                .code
        };
        assert_eq!(refused(&mut lab, HOME), "quota");
        let held = [lab.knock(id).unwrap(), lab.knock(id).unwrap()];
        assert_eq!(lab.knock(id).err(), Some("busy"));
        lab.rooms.left(held[0].0, held[0].1, lab.now);
        assert!(lab.knock(id).is_ok());
        lab.host(first, FromHost::Close);
        let _again = lab.open(HOME);
        for n in 0..61 {
            std::mem::forget(lab.open(&format!("198.51.100.{n}")).1);
        }
        assert_eq!(refused(&mut lab, "203.0.113.1"), "full");
    }
    #[tokio::test]
    async fn a_reconnecting_guest_replaces_its_dead_connection() {
        let mut lab = Lab::new();
        let (key, mut host, id, _) = lab.open(HOME);
        let (old, mut dead) = lab.play(key, &mut host, id);
        let (_, guest, _rx) = lab.knock(id).unwrap();
        let _m = lab.host(key, FromHost::Admit { guest }).unwrap();
        // Not before the replacement really works.
        assert!(!cut(&mut dead));
        assert!(lab.rooms.paired(key.room, guest));
        assert!(cut(&mut dead));
        next(&mut host);
        next(&mut host);
        lab.rooms.ended(key.room, old, lab.now);
        assert!(quiet(&mut host));
        assert_eq!(lab.rooms.counts(), (1, 1, 0));
    }
}
