//! A minimal game client for tests. It works with Rusthena and with rAthena.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use rusthena_protocol::client::pin_keys;
use rusthena_protocol::frame::{Length, LengthTable};
use rusthena_protocol::pos::encode_pos;
use rusthena_protocol::wire::{Reader, Writer};
use rusthena_protocol::{Bytes, BytesMut, NAME_LEN, Pos};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TIMEOUT: Duration = Duration::from_secs(10);

fn server_lengths() -> LengthTable {
    let entries = include_str!("server_packets.txt").lines().filter(|l| !l.starts_with('#')).map(|l| {
        let (id, len) = l.split_once(' ').expect("two columns");
        let len: i32 = len.parse().expect("length");
        let id = u16::from_str_radix(id, 16).expect("hex id");
        (id, usize::try_from(len).map_or(Length::Variable, Length::Fixed))
    });
    LengthTable::new(entries)
}

pub fn id_of(packet: &[u8]) -> u16 {
    u16::from_le_bytes([packet[0], packet[1]])
}

pub struct Connection {
    stream: TcpStream,
    buf: BytesMut,
    lengths: LengthTable,
}

impl Connection {
    pub async fn open(address: SocketAddr) -> anyhow::Result<Self> {
        let stream = TcpStream::connect(address).await.with_context(|| format!("connecting to {address}"))?;
        stream.set_nodelay(true)?;
        Ok(Self { stream, buf: BytesMut::new(), lengths: server_lengths() })
    }

    pub async fn send(&mut self, packet: &[u8]) -> anyhow::Result<()> {
        Ok(self.stream.write_all(packet).await?)
    }

    /// `None` when the server closed the connection. Safe to cancel.
    pub async fn next(&mut self) -> anyhow::Result<Option<Bytes>> {
        loop {
            if let Some(packet) = self.lengths.next(&mut self.buf)? {
                return Ok(Some(packet));
            }
            if self.stream.read_buf(&mut self.buf).await? == 0 {
                return Ok(None);
            }
        }
    }

    /// Skips packets until one of these ids arrives.
    pub async fn expect(&mut self, ids: &[u16]) -> anyhow::Result<Bytes> {
        let wait = async {
            while let Some(packet) = self.next().await? {
                if ids.contains(&id_of(&packet)) {
                    return Ok(packet);
                }
            }
            bail!("connection closed while waiting for {ids:04x?}")
        };
        tokio::time::timeout(TIMEOUT, wait).await.with_context(|| format!("no packet {ids:04x?}"))?
    }

    /// Waits for the server to close the connection.
    pub async fn closed(&mut self) -> anyhow::Result<()> {
        let wait = async { while let Ok(Some(_)) = self.next().await {} };
        tokio::time::timeout(TIMEOUT, wait).await.context("the connection stays open")
    }

    async fn raw(&mut self, len: usize) -> anyhow::Result<BytesMut> {
        while self.buf.len() < len {
            ensure!(self.stream.read_buf(&mut self.buf).await? > 0, "connection closed");
        }
        Ok(self.buf.split_to(len))
    }
}

/// Proof of login, passed on to the next server.
#[derive(Debug, Clone)]
pub struct Login {
    pub account_id: u32,
    pub id1: u32,
    pub id2: u32,
    pub sex: u8,
    /// For requests over HTTP.
    pub token: String,
    pub char_server: SocketAddr,
}

/// `Err` holds the refusing packet.
pub async fn login(address: SocketAddr, user: &str, password: &str) -> anyhow::Result<Result<Login, Bytes>> {
    let mut c = Connection::open(address).await?;
    let request =
        Writer::fixed(0x0064).u32(1).text(user.as_bytes(), NAME_LEN).text(password.as_bytes(), NAME_LEN).u8(0).finish();
    c.send(&request).await?;
    let answer = c.expect(&[0x0ac4, 0x083e, 0x0081]).await?;
    if id_of(&answer) != 0x0ac4 {
        return Ok(Err(answer));
    }
    let mut r = Reader::new(&answer[4..]);
    let (id1, account_id, id2) = (r.u32()?, r.u32()?, r.u32()?);
    r.bytes(4 + 26)?;
    let sex = r.u8()?;
    let token = String::from_utf8_lossy(r.bytes(17)?).trim_end_matches('\0').to_owned();
    let char_server = address_from(&mut r)?;
    Ok(Ok(Login { account_id, id1, id2, sex, token, char_server }))
}

fn address_from(r: &mut Reader<'_>) -> anyhow::Result<SocketAddr> {
    let ip = r.bytes(4)?;
    Ok((Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3]), r.u16()?).into())
}

/// Enters character selection and stops where the server says what it wants
/// to know about the PIN; the packet is `0x08b9`.
pub async fn open_characters(login: &Login) -> anyhow::Result<(Connection, Bytes)> {
    let mut c = Connection::open(login.char_server).await?;
    let request = Writer::fixed(0x0065).u32(login.account_id).u32(login.id1).u32(login.id2).u16(0).u8(login.sex);
    c.send(&request.finish()).await?;
    let echo = tokio::time::timeout(TIMEOUT, c.raw(4)).await.context("no answer")??;
    ensure!(echo[..] == login.account_id.to_le_bytes(), "refused by the character server: {echo:02x?}");
    let asked = c.expect(&[0x08b9]).await?;
    Ok((c, asked))
}

pub async fn enter_characters(login: &Login) -> anyhow::Result<Connection> {
    let (mut c, mut asked) = open_characters(login).await?;
    loop {
        let mut r = Reader::new(&asked[2..]);
        let (seed, _, state) = (r.u32()?, r.u32()?, r.u16()?);
        let id = match state {
            0 => return Ok(c),
            1 => 0x08b8,
            2 | 4 => 0x08ba,
            other => bail!("the PIN was refused: {other}"),
        };
        c.send(&Writer::fixed(id).u32(login.account_id).raw(&press_pin(PIN, seed)).finish()).await?;
        asked = c.expect(&[0x08b9]).await?;
    }
}

/// What every bot uses.
pub const PIN: [u8; 4] = *b"2846";

/// The keys to press for a PIN after the server sent `seed`.
pub fn press_pin(pin: [u8; 4], seed: u32) -> [u8; 4] {
    let keys = pin_keys(seed);
    pin.map(|d| b'0' + keys.iter().position(|k| *k == d - b'0').unwrap_or(0) as u8)
}

pub async fn create_character(c: &mut Connection, name: &str, slot: u8) -> anyhow::Result<Bytes> {
    let request = Writer::fixed(0x0a39).text(name.as_bytes(), NAME_LEN).u8(slot).u16(1).u16(2).u32(0).u8(1);
    c.send(&request.finish()).await?;
    c.expect(&[0x0b6f, 0x006e]).await
}

pub async fn character_count(c: &mut Connection) -> anyhow::Result<usize> {
    c.send(&Writer::fixed(0x09a1).finish()).await?;
    let list = c.expect(&[0x0b72]).await?;
    Ok((list.len() - 4) / 175)
}

pub struct Player {
    pub login: Login,
    pub char_id: u32,
    pub name: String,
    pub map: String,
    pub pos: Pos,
    pub connection: Connection,
}

/// Picks a character and stops just before the client reports the map loaded.
pub async fn enter_world(login: &Login, mut c: Connection, name: &str, slot: u8) -> anyhow::Result<Player> {
    c.send(&Writer::fixed(0x0066).u8(slot).finish()).await?;
    let answer = c.expect(&[0x0ac5, 0x006c, 0x0840]).await?;
    ensure!(id_of(&answer) == 0x0ac5, "character refused: {:04x}", id_of(&answer));
    let mut r = Reader::new(&answer[2..]);
    let char_id = r.u32()?;
    r.bytes(16)?;
    let address = address_from(&mut r)?;
    drop(c);

    let mut connection = Connection::open(address).await?;
    connection.send(&map_ticket(login, char_id)).await?;
    let mut player = Player {
        login: login.clone(),
        char_id,
        name: name.to_owned(),
        map: String::new(),
        pos: Pos::default(),
        connection,
    };
    player.map_change().await?;
    Ok(player)
}

pub fn map_ticket(login: &Login, char_id: u32) -> Bytes {
    Writer::fixed(0x0436).u32(login.account_id).u32(char_id).u32(login.id1).u32(0).u32(0).u8(login.sex).finish()
}

impl Player {
    /// Logs in and enters the world, creating the character if needed.
    pub async fn join(address: SocketAddr, user: &str, password: &str, name: &str) -> anyhow::Result<Self> {
        let login = login(address, user, password).await?.map_err(|p| anyhow::anyhow!("login refused: {p:02x?}"))?;
        let mut c = enter_characters(&login).await?;
        if character_count(&mut c).await? == 0 {
            let created = create_character(&mut c, name, 0).await?;
            ensure!(id_of(&created) == 0x0b6f, "creating {name} was refused");
        }
        let mut player = enter_world(&login, c, name, 0).await?;
        player.loaded().await?;
        Ok(player)
    }

    /// Waits until the server sends the player to a map.
    pub async fn map_change(&mut self) -> anyhow::Result<()> {
        let packet = self.connection.expect(&[0x0091]).await?;
        self.apply_map_change(&packet)
    }

    pub fn apply_map_change(&mut self, packet: &[u8]) -> anyhow::Result<()> {
        let mut r = Reader::new(&packet[2..]);
        let file = String::from_utf8(r.text(16)?.to_vec())?;
        self.map = file.trim_end_matches(".gat").to_owned();
        self.pos = Pos::new(r.u16()?, r.u16()?);
        Ok(())
    }

    pub async fn loaded(&mut self) -> anyhow::Result<()> {
        self.connection.send(&[0x7d, 0x00]).await
    }

    pub async fn walk(&mut self, to: Pos) -> anyhow::Result<()> {
        self.connection.send(&Writer::fixed(0x035f).raw(&encode_pos(to, 0)).finish()).await
    }

    pub async fn say(&mut self, message: &str) -> anyhow::Result<()> {
        let text = format!("{} : {message}", self.name);
        self.connection.send(&Writer::variable(0x00f3).raw(text.as_bytes()).finish()).await
    }

    pub async fn talk_to(&mut self, npc: u32) -> anyhow::Result<()> {
        self.connection.send(&Writer::fixed(0x0090).u32(npc).u8(1).finish()).await
    }

    pub async fn next(&mut self, npc: u32) -> anyhow::Result<()> {
        self.connection.send(&Writer::fixed(0x00b9).u32(npc).finish()).await
    }

    pub async fn close(&mut self, npc: u32) -> anyhow::Result<()> {
        self.connection.send(&Writer::fixed(0x0146).u32(npc).finish()).await
    }

    /// Choices count from one.
    pub async fn choose(&mut self, npc: u32, choice: u8) -> anyhow::Result<()> {
        self.connection.send(&Writer::fixed(0x00b8).u32(npc).u8(choice).finish()).await
    }

    pub async fn attack(&mut self, target: u32) -> anyhow::Result<()> {
        self.connection.send(&Writer::fixed(0x0437).u32(target).u8(7).finish()).await
    }

    pub async fn pick_up(&mut self, item: u32) -> anyhow::Result<()> {
        self.connection.send(&Writer::fixed(0x0362).u32(item).finish()).await
    }

    pub async fn ask_time(&mut self) -> anyhow::Result<()> {
        self.connection.send(&Writer::fixed(0x0360).u32(0).finish()).await
    }

    pub async fn character_select(&mut self) -> anyhow::Result<()> {
        self.connection.send(&[0xb2, 0x00, 1]).await?;
        self.connection.expect(&[0x00b3]).await.map(drop)
    }
}
