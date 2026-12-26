# n8n-nodes-wigwag

WhatsApp in [n8n](https://n8n.io), through [Wigwag](https://github.com/blackshrub/wigwag): the only one of nine self-hosted WhatsApp
gateways that finishes a send after a crash, and the lightest of them.

- **Wigwag** does everything the gateway can: messages, pictures and files, polls, groups, contacts, blasts, schedules, calls and the rest of
  its 258 operations. It also works as a tool for an AI agent.
- **Wigwag Trigger** starts a workflow when a message, a reaction, a call or another event comes in. It registers itself at the gateway and
  removes itself when you turn the workflow off. A request without the right signature is refused.

## Install

In n8n, open **Settings**, then **Community nodes**, choose **Install** and enter `n8n-nodes-wigwag`.

Without that screen, install it in the container and restart:

```sh
docker exec n8n sh -c 'mkdir -p ~/.n8n/nodes && cd ~/.n8n/nodes && npm i --legacy-peer-deps n8n-nodes-wigwag'
docker restart n8n
```

Tested with n8n 3.7.

## Connect

Make a key for n8n in the dashboard of Wigwag under **Keys**. Give it `read` and `send`, and `manage` when you want the trigger. In n8n,
add a credential of the type **Wigwag API** with the address of the gateway and that key.

The two must reach each other. If n8n runs in Docker, `localhost` is n8n itself, so use the name of the gateway's container. For the trigger,
`WEBHOOK_URL` of n8n has to be an address the gateway can open.

## Good to know

- **To** takes a phone number with country code, or the address of a group.
- **File** takes the name of a binary field such as `data`, an address, or the ID of a file the gateway has.
- When n8n tries a node again, the message goes out once: the node sends the same key and the gateway recognises it.
- What the fields cannot hold goes into **Extra Fields (JSON)**, for example a list from an expression.

## Build it

```sh
npm install
npm pack
node try.mjs    # runs both nodes in a real n8n next to a gateway with practice phones, needs Docker
```
