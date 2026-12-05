# A Sandboxing Systemd Unit For Etesync-dav
This is an example systemd unit file that installs and start etesync-dav.
You will want to adapt it to your use case.


To use etesync-dav via this unit you need to:
* install the unit

* start the unit

* create your local user with the [management UI](http://localhost:37358)

## FAQ
### How should I generate the credential files?

Create your local user with [management UI](http://localhost:37358) as described in the
[readme](https://github.com/etesync/etesync-dav/blob/master/README.md#configuration-and-running)

### How can I install this unit?
Symlink it to `/etc/systemd/system/etesync-dav@.service`
and then run `sudo systemctl daemon-reload`.

### How do I start this unit?
For each user run `sudo systemctl enable etesync-dav@$USER` and `sudo systemctl start etesync-dav@$USER`.

### Can this unit handle multiple users on the same host?
Yes but each user will need to use a different port by setting ETESYNC_LISTEN_PORT using
`sudo systemctl edit etesync-dav@$USER` to create
```
[Service]
Environment=ETESYNC_LISTEN_PORT=45625
```

### How can I see the unit's logs?
`journalctl -f -u etesync-dav@$USER`

### Why does it install etesync-dav?
This unit installs etesync-dav
because etesync-dav is not available in Debian and somebody has to do the install.
This keeps the starting and installation in one place and means that only the latest version of etesync-dav is ever started.

### Why all the sandboxing systemd parameters?
Defence in depth: etesync-dav is a network service that holds your EteSync session. The sandboxing
means that, should it ever be compromised, it does not have access to your files. It could however
still steal your EteSync session as well as steal or modify your calendars and contacts.

### What about limiting network usage?
etesync-dav needs to reach your EteSync server; you can restrict it further with `IPAddressDeny=`
and `IPAddressAllow=` (localhost, your DNS server and your EteSync server).

### Is there a race at startup?
Yes, systemd considers the service ready before it has opened its socket. etesync-dav starts in
well under a second, so in practice this rarely matters.

### What about stopping evil code from bitcoin mining?
Reduce `CPUQuota`: etesync-dav needs very little CPU (the initial sync of a large account is the
heaviest part).

### Is etesync-dav downloaded after every reboot?
No, the wheel is cached by pip.

### Can I use a downloaded binary instead of PyPI?
Yes: drop the `pip3` line and point `ExecStart` at the binary (e.g. `/usr/local/bin/etesync-dav`).

### Is the etesync cache lost on reboot?
No, however if your /var/cache is not on an encrypted disk, considering using
`sudo systemctl edit etesync-dav@`
to move the cache to /run (which is kept in memory).
by adding `Environment=ETESYNC_DATA_DIR=%t/%N/data` with `sudo systemctl edit etesync-dav@`
In this case you should
```
mkdir ~/.local/share/etesync-dav
sudo cp /var/cache/etesync-dav@$USER/data/etesync_creds htpaswd ~/.local/share/etesync-dav/
sudo chown $USER ~/.local/share/etesync-dav/*
```
so that the unit can copy the credentials into the volatile cache after each restart.

### What version of systemd does the unit work with?
Systemd is a moving target, the unit needs 235 or newer (for `CacheDirectory=`)

### Why install etesync-dav in /tmp rather than the run directory?
The `/run` filesystem is mounted `noexec`, so the binary pip installs could not be executed from
there.

### Can I increase the logging?
Yes, use `sudo systemctl edit etesync-dav@` to add `Environment=EXTRA_ARGS=--debug` in the `[Service]` section.

### Can I stop the messages from `pip3`?
Yes, use `sudo systemctl edit etesync-dav@` to add `Environment=PIP_ARGS=--quiet` in the `[Service]` section.

### How can I get this unit to start after my encrypted home directory is available?
Use `sudo systemctl edit etesync-dav@` to add something like
```
[Install]
WantedBy=
WantedBy=home-%i.mount
```
