use super::{Network, Result};
use rusty_wires_engine::{Device, Now, Random, Sink};
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::UdpSocket,
    time::{Instant, sleep_until},
};
use ts_netstack_smoltcp::{
    HasChannel, WakingPipeSender,
    netcore::{Config, NetstackControl},
};

struct Entropy;
impl Random for Entropy {
    fn fill(&mut self, out: &mut [u8]) {
        rand::fill(out);
    }
}

struct Packets {
    ip: WakingPipeSender,
    udp: Vec<(SocketAddr, Vec<u8>)>,
}
impl Sink for Packets {
    fn network(&mut self, to: SocketAddr, datagram: &[u8]) {
        self.udp.push((to, datagram.to_vec()));
    }
    fn tunnel(&mut self, packet: &[u8]) {
        self.ip.send(packet);
    }
}

impl Network {
    pub async fn wireguard(path: &Path) -> Result<Self> {
        let file = rusty_wires_conf::file::File::parse(&std::fs::read_to_string(path)?)?;
        let addresses = file
            .quick
            .addresses
            .iter()
            .map(|addr| addr.split('/').next().unwrap().parse::<IpAddr>())
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let local = *addresses.first().ok_or("WireGuard Address is missing")?;
        if file.private_key.is_none() || file.peers.is_empty() {
            return Err("WireGuard requires a PrivateKey and a Peer".into());
        }
        let update = file.update(true)?;
        let ipv6 = update
            .peers
            .iter()
            .any(|p| p.endpoint.is_some_and(|ep| ep.is_ipv6()));
        let bind = if ipv6 { "::" } else { "0.0.0.0" };
        let udp = UdpSocket::bind((bind, file.listen_port.unwrap_or(0))).await?;
        let mtu = usize::from(file.quick.mtu.unwrap_or(1280));
        let (stack, mut pipe) = ts_netstack_smoltcp::piped(Config {
            mtu,
            ..Default::default()
        });
        let channel = stack.command_channel();
        stack.spawn_tokio();
        channel.set_ips(addresses).await?;
        let mut device = Device::new(Entropy, mtu);
        let start = Instant::now();
        let now = move || Now {
            steady: start.elapsed(),
            unix: SystemTime::now().duration_since(UNIX_EPOCH).unwrap(),
        };
        let mut packets = Packets {
            ip: pipe.tx,
            udp: Vec::new(),
        };
        device.apply(&update, now(), &mut packets);
        eprintln!("WireGuard {local} · UDP {}", udp.local_addr()?);
        tokio::spawn(async move {
            let mut buf = vec![0; 65536];
            loop {
                for (addr, packet) in packets.udp.drain(..) {
                    if let Err(error) = udp.send_to(&packet, addr).await {
                        eprintln!("WireGuard send: {error}");
                    }
                }
                let tick = device.next_tick();
                tokio::select! {
                    data = udp.recv_from(&mut buf) => match data {
                        Ok((len, from)) => device.from_network(&mut buf[..len], from, now(), &mut packets),
                        Err(error) => { eprintln!("WireGuard receive: {error}"); return; }
                    },
                    packet = pipe.rx.recv_async() => match packet {
                        Some(packet) => device.from_tunnel(&packet, now(), &mut packets),
                        None => return,
                    },
                    _ = sleep_until(start + tick.unwrap_or_default()), if tick.is_some() => device.tick(now(), &mut packets),
                }
            }
        });
        Ok(Self::Wireguard(channel, local))
    }
}
