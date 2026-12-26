# Another computer's agents

**Work in progress.** The window cannot use another computer yet, and only development builds have
the commands on this page. What is here already is the other side: a computer that offers its
agents, and the pairing that decides who may use them.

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
for each connection. It may run beside a window of Partitur, but only once per user.

`serve` listens on UDP port 7411 on every IPv4 address of the computer. `--listen` names another
address and port:

```sh
partitur serve --listen 192.168.1.20:7411
partitur serve --listen [::]:7411
```

The host's firewall has to let UDP through on that port. Keep a host that is on the internet, such
as a rented server, behind a VPN and let `serve` listen on the VPN's address, or allow only your
own address in the firewall.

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
that computer**, so leave these files out of anything you share, and be careful with backups. If a
laptop's file got into other hands, run `partitur unpair` on the host, delete the file on the laptop
and pair again. If a host's did, delete it there, and pair every laptop again.

A file that is damaged is never replaced without a word: `serve` does not start and names it.
