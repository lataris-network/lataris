# Lataris

## Documentation

- [Running a node](https://github.com/lataris-network/lataris/blob/main/docs/NODE.md) — the node's options, files and RPC
- [The block explorer](https://github.com/lataris-network/lataris/blob/main/docs/EXPLORER.md) — what the explorer page shows and serves
- [The node image](https://github.com/lataris-network/lataris/blob/main/docs/DOCKER.md) — the container this service runs, and how to check it

## What you get on StartOS

- A full node of the Lataris main network. It checks every block and every transaction itself and keeps the whole chain on this server.
- The **Block Explorer** interface: the explorer of your own node. It shows the chain, the mempool and the network as your node sees them.
- The **Peer** interface on port 47333: other Lataris nodes connect to it.

The service does not mine and holds no wallet. Your coins are never on this server.

## Getting set up

1. Start the service. The first start takes a while: the node opens its database and then downloads and checks the chain.
2. Watch the **Node** health check. It reads *catching up* with the block it has reached, and *in sync* when it is at the tip of the chain. The explorer page fills in as the node catches up.
3. Open the **Block Explorer** interface to see your node's view of the network.
4. Optional: to let other nodes connect to yours, make the **Peer** interface reachable from the internet and forward TCP port 47333 on your router to this server. Without it the node still syncs and works, and makes outgoing connections only.

## Good to know

The Block Explorer interface has no login. It is read-only, and it shows what is public on the chain. Open it to the devices you trust, as you would any page of your server.

Backups hold the node's small files only. After a restore the node downloads the chain again.
