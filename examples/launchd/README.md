# Startup file for macOS

`com.etesync.etesync-dav.plist` is an "agent configuration file" for
macOS' `launchd`. See the manual pages for `launchd`, `launchd.plist`,
and `launchctl` for details.

It runs `/usr/local/bin/etesync-dav`. If you installed `etesync-dav.app` instead, change `Program`
to `/Applications/etesync-dav.app/Contents/MacOS/etesync-dav`.

You should place this file in:

    ~/Library/LaunchAgents

After doing so, `etesync-dav` will start automatically when you log in.
Also, you can start and stop it via `launchctl`.

If you have updated an _already running service_, for example:

```sh
$ cp etesync-dav /usr/local/bin/etesync-dav
```

you may need to restart it as follows:

```sh
$ launchctl kickstart -k gui/$(id -u)/com.etesync.etesync-dav
```
