# Another computer's agents

A *host* is a computer that runs agents, git and file reads for a Partitur on another computer,
the *client*. The code and the agents' logins are on the host, and so is the work of the linters
and tests the agents run. The projects, the sessions and their transcripts stay on the client.

The host runs Linux. The window can use a host from Linux, macOS and Windows; from macOS and
Windows this has not been tried yet.

## The short way

1. Install Partitur on both computers, in the same version. On the host, log in to the agents and
   check out the code as you would to work there.
2. On the host, start the service of the Arch and Debian packages, and let it run while you are not
   logged in:

   ```sh
   systemctl --user enable --now partitur-serve
   sudo loginctl enable-linger "$USER"
   ```

   With the AppImage, run it as `./partitur-<version>-x86_64.AppImage serve` in a terminal
   instead, and use its name for `partitur` below. If the host has a firewall, let UDP port 7411
   through.
3. On the host, get a code:

   ```sh
   partitur pair
   ```

4. On the client, open the settings (`Ctrl ,`, on macOS `⌘,`), pick `Hosts` and `+ Add a host`.
   Enter a name for the host, its address and the code, and press `Pair and add`.
5. In the tree, click `open project folder`, pick the host and then the folder with the code.

From there a session is started and used like one on this computer.

## Working on a host

The name of the host stands beside the name of its project in the tree. The agents, their
backends and the default backend are the host's, from the `config.toml` there. The other settings
are the client's and the project's.

**Connecting.** Partitur connects a host when it starts, if an open project is on it, when you add
the host and when you press `Connect`. After a lost connection it does not connect again by itself.

**While a host is not connected,** its project says `not connected` or `connecting…` in the tree,
and its sessions are dimmed. A click on the state shows the reason and `Connect`, which also stand
where the prompt box would be. You can still read the transcripts, and archive and delete the
sessions. Starting or prompting an agent, answering it, reviews and everything git reads have to
wait. A project whose host is no longer in the settings says `not set up` and stays readable in the
same way. Deleting a session then leaves its worktree and branch on the host.

**When the connection is lost,** the agents that ran for the client end, and a turn that was running
fails. Connect again and send the next prompt: a new agent goes on with the session. What the old
one had already written to the host's disk is still there.

**Opening files.** A file that is clicked in a transcript is on the host, so the client needs a
command that can open it there. Set it as `File opener` of the host in the settings, for example
`code --remote ssh-remote+host -g {path}:{line}`. A `file_opener` of the project or repository wins
over it. The client's own file opener is never used for a host's file. Links open on the client.

**Attaching files.** Pictures (PNG, JPEG, GIF and WebP) are sent with the prompt. Any other file is
refused, since the agent could not read it: copy it to the host and name its path in the prompt.

**Quitting** Partitur on the client ends its agents on the host. While one is working, Partitur asks
first; a turn that is cut off this way shows as [interrupted](sessions.md#interrupted-sessions) at
the next start. On macOS, `⌘Q` may quit without asking.

## Running a host

Both computers need the same version of Partitur: two different versions refuse each other and name
both. A running `serve` stays on the old version after an update until it is started again, with
`systemctl --user restart partitur-serve`. That ends the agents that run there.

`partitur serve` and the commands for pairing are in Partitur for Linux; on macOS and Windows only
development builds have them. The service `partitur-serve` runs this command, and no package starts
it for you. Its messages are in `journalctl --user -u partitur-serve`. The service asks your login
shell for its environment, so agents find the commands your terminal finds; after a change of the
shell's files, restart the service. To run it by hand:

```sh
partitur serve
```

It opens no window and runs until Ctrl-C or SIGTERM, or until its terminal is closed. The
agents are those of the host's own `config.toml` ([configuration](configuration.md)), which is read
anew for each connection. While that file is broken, the built-in agent takes their place, and
`serve` does not start without `--listen`. It may run beside a window of Partitur, but only once
per user, so not beside the service.

While at least one computer is connected, the host does not go to sleep: `serve` asks
systemd-logind to block suspend and hibernation, and `systemd-inhibit --list` shows that lock as
`Partitur`. The screen still locks and turns off. Once the last computer has disconnected, or its
connection timed out, the host's own sleep settings apply again. Without logind, or when it
refuses, `serve` goes on all the same, and its messages say why the host may sleep.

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
address. So one stranger cannot keep your client out, but one with many addresses can, for as long
as they go on. Clients that are connected already notice nothing.

## Pairing

A host lets in only the computers that were paired with it. While `partitur serve` runs, open a
second terminal on the host:

```sh
partitur pair
```

This prints a code such as `7K2QF-9XH4M-…`. It works once and for 10 minutes, and five wrong
guesses end it. A new `partitur pair` replaces the code before. The code is typed on the client and
never sent: both computers only prove to each other that they know it. From then on each knows the
other by its certificate, and no code is needed again.

**Whoever is paired can do what you can do on the host.** The client starts agents there under your
user, and agents run commands. Pair only computers you trust like your own account, and give the
code to nobody.

```sh
partitur paired           # the names of the paired computers, one per line
partitur unpair client    # removes the one called client
```

A computer that is removed loses its connection within a few seconds, and its agents end. `paired`
and `unpair` also work while `serve` does not run.

## The files

Everything is in Partitur's data folder: on Linux `~/.local/share/partitur`, on macOS
`~/Library/Application Support/mhert.partitur`, on Windows `%APPDATA%\mhert\partitur\data`.

| File | What it is |
| --- | --- |
| `serve/identity.json` | the host's certificate and private key |
| `serve/clients/<fingerprint>.json` | one paired computer: its name and certificate |
| `serve/code.json` | the code that is valid now |
| `remote/identity.json` | the client's certificate and private key |
| `remote/hosts.json` | on the client: the certificate of each host it was paired with |

On Linux and macOS only your user can read them. **Whoever copies an `identity.json` can pose as
that computer**, so leave these files out of anything you share, and be careful with backups.

A file that is damaged is never replaced without a word: `serve` does not start and names it. `partitur unpair`
still removes any other computer, and names the damaged file too.

## When a key got into other hands

**The host's:** stop `partitur serve` first (the service with `systemctl --user stop
partitur-serve`), since it goes on with the old key for as long as it runs. Then delete
`serve/identity.json`, start `serve` again and pair every client again, with `Pair again` in the
host's row of the settings. Until a client is paired again, it still trusts the old key.

**A client's**, or the whole client computer: run `partitur unpair` on the host. That ends the connection and
the agents, but not everything that was done before: whoever had the key could run commands as your
user, so a program they left behind goes on, and may have read the host's key or paired another
computer. If you cannot rule that out, treat your account on the host as broken into:

1. Stop `partitur serve`, and end every program you do not know.
2. Delete the folder `serve` in the data folder. This removes the host's key and every pairing.
3. Change the logins and keys that the account could read, the agents' among them.
4. Start `serve` again and pair the computers you trust.

If you still have the client computer, delete its `remote/identity.json` before you pair it again.