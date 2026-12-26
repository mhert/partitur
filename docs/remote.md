# Another computer's agents

**Work in progress.** The window cannot use another computer yet. What is here already is the other
side: a computer that offers its agents, and the pairing that decides who may use them. The
commands on this page are in Partitur for Linux; on macOS and Windows only development builds have
them.

A *host* is a computer that runs agents, git and file reads for a Partitur on another computer,
the *laptop*. The code and the agents' logins are on the host. The projects, the sessions and
their transcripts stay on the laptop.

## Running a host

Partitur is installed on both computers, in the same version: two different versions refuse each
other and name both. On the host run

```sh
partitur serve
```

It opens no window and runs until Ctrl-C or SIGTERM, or until its terminal is closed. The agents
are those of the host's own `config.toml` ([configuration](configuration.md)), which is read anew
for each connection. While that file is broken, the built-in agent takes their place, and `serve`
does not start without `--listen`. It may run beside a window of Partitur, but only once per user.

`serve` listens on UDP port 7411 on every IPv4 address of the computer. `listen` in the table
`serve` of its `config.toml` names another IP address and port
([configuration](configuration.md#hosts)), and `--listen` wins over both:

```sh
partitur serve --listen 192.168.1.20:7411
partitur serve --listen [::]:7411
```

The host's firewall has to let UDP through on that port. Keep a host that is on the internet, such
as a rented server, behind a VPN and let `serve` listen on the VPN's address, or allow only your
own address in the firewall.

At most 16 computers can be on their way to a connection at the same time, 4 of them from the same
address. So one stranger cannot keep your laptop out, but one with many addresses can, for as long
as they go on. Laptops that are connected already notice nothing.

When the connection is lost, the agents that ran for that laptop end. The next connection starts
new ones.

## Pairing

A host lets in only the computers that were paired with it. While `partitur serve` runs, open a
second terminal on the host:

```sh
partitur pair
```

This prints a code such as `7K2QF-9XH4M-…`. It works once and for 10 minutes, and five wrong
guesses end it. A new `partitur pair` replaces the code before. The code is typed on the laptop and
never sent: both computers only prove to each other that they know it. From then on each knows the
other by its certificate, and no code is needed again.

**Whoever is paired can do what you can do on the host.** The laptop starts agents there under your
user, and agents run commands. Pair only computers you trust like your own account, and give the
code to nobody.

```sh
partitur paired           # the names of the paired computers, one per line
partitur unpair laptop    # removes the one called laptop
```

A computer that is removed loses its connection within a few seconds, and its agents end. `paired`
and `unpair` also work while `serve` does not run.

## The files

Everything is in Partitur's data folder: on Linux `~/.local/share/partitur`, on macOS
`~/Library/Application Support/mhert.partitur`, on Windows `%APPDATA%\mhert\partitur\data`.

| File | What it is |
| --- | --- |
| `serve/identity.json` | the host's certificate and private key |
| `serve/laptops/<fingerprint>.json` | one paired computer: its name and certificate |
| `serve/code.json` | the code that is valid now |
| `remote/identity.json` | the laptop's certificate and private key |

On Linux and macOS only your user can read them. **Whoever copies an `identity.json` can pose as
that computer**, so leave these files out of anything you share, and be careful with backups.

A file that is damaged is never replaced without a word: `serve` does not start and names it. `partitur unpair`
still removes any other computer, and names the damaged file too.

## When a key got into other hands

**The host's:** stop `partitur serve` first, since it goes on with the old key for as long as it
runs. Then delete `serve/identity.json`, start `serve` again and pair every laptop again. Until a
laptop is paired again, it still trusts the old key.

**A laptop's**, or the whole laptop: run `partitur unpair` on the host. That ends the connection and
the agents, but not everything that was done before: whoever had the key could run commands as your
user, so a program they left behind goes on, and may have read the host's key or paired another
computer. If you cannot rule that out, treat your account on the host as broken into:

1. Stop `partitur serve`, and end every program you do not know.
2. Delete the folder `serve` in the data folder. This removes the host's key and every pairing.
3. Change the logins and keys that the account could read, the agents' among them.
4. Start `serve` again and pair the computers you trust.

If you still have the laptop, delete its `remote/identity.json` before you pair it again.