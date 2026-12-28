<p align="center"><img src="docs/icon.png" width="128" alt=""></p>
<h1 align="center">DiskWiz</h1>
<p align="center">Shows what fills your Mac, what can safely go, and what slows it down.</p>
<p align="center"><a href="https://github.com/AfroComputerMan/diskwiz/releases/latest"><b>Download for Mac</b></a><br>Apple silicon, macOS 26 or later</p>

![The Overview screen: 22 GB free of 228 GB, of which 1.8 GB is safe to clean](docs/overview.png)

DiskWiz lives in the menu bar and keeps an eye on your disk, memory and processor. When something runs short, it
tells you what is behind it and offers the button that fixes it. It is made for people who build software: it knows
the caches, old toolchains, idle `node_modules`, Docker leftovers and agent logs that eat a developer's disk.

It also comes as a command, `diskwiz`, with limits on what a coding agent may delete.

<sub>The pictures show made-up data.</sub>

## What it does

<table>
<tr>
<td width="50%"><img src="docs/clean.png" alt="Clean up: items grouped by what it costs to lose them"><br><b>Clean up</b> sorts everything by what it costs you: nothing, a slower first start, a new download, or gone for good.</td>
<td width="50%"><img src="docs/activity.png" alt="Activity: live processor, graphics and memory use by app"><br><b>Activity</b> groups processes by app and by agent session, live, and says how much memory quitting one gives back.</td>
</tr>
<tr>
<td><img src="docs/timeline.png" alt="Timeline: use, temperatures and events of the last hours"><br><b>Timeline</b> keeps 14 days of use, temperatures and events, such as which app used the microphone, so you can see what happened when the fans went on.</td>
<td align="center"><img src="docs/menu.png" width="250" alt="The menu bar panel with disk, memory and processor"><br><b>The menu bar panel</b> has the short version and one button.</td>
</tr>
</table>

**Explore** shows the biggest folders and tells you for each whether it can go, **Startup** lists what starts with your
Mac and switches it off, and **History** shows what you cleaned and how much of it grew back.

## Install

1. Download `DiskWiz.dmg` from the [latest release](https://github.com/AfroComputerMan/diskwiz/releases/latest) and drag
   DiskWiz to Applications.
2. Open it. macOS will say it cannot check the app for malware, because DiskWiz is not registered with Apple. Go to
   System Settings, Privacy & Security, scroll down and click **Open Anyway**. You only do this once.
3. To use the command in a terminal as well:

   ```sh
   mkdir -p ~/.local/bin
   ln -sf /Applications/DiskWiz.app/Contents/MacOS/diskwiz-engine ~/.local/bin/diskwiz
   echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
   ```

   If you put the app in the Applications folder of your home folder, the path starts with `~/Applications`.

DiskWiz looks for a new version every six hours and installs it by itself while its window is closed. It only accepts a
newer version that carries the same signature as the one you have. **Check for Updates…** in the DiskWiz menu does it
right away.

To remove it, turn off Open at Login in its menu and delete the app, `~/.cache/diskwiz`,
`~/.local/share/diskwiz/timeline` and `~/.local/bin/diskwiz`.

## Permissions

Looking and cleaning never need your password. The one exception is in Startup: if you switch a background service that
belongs to the whole Mac, macOS asks for an administrator, and that one command runs as administrator.

| macOS asks for | What it is for | Without it |
| --- | --- | --- |
| Full Disk Access | Reading the folders of other apps, and the permission changes in Timeline | Those folders are left out, and DiskWiz says which |
| Desktop, Documents, Downloads, Music, iCloud Drive, data of other apps | The same, folder by folder, if you press **Ask me** instead of giving full access. iCloud Drive is only measured, never cleaned | They are left out |
| Automation, System Events | The list of apps that open at login | Startup shows everything except those apps |

What DiskWiz finds stays on your Mac. By itself it uses the internet only to get new versions from GitHub.

If you press **Ask T3** on an alert, it opens your own T3 Code or Claude Code with a question about that alert. That agent
then reads the details, with names of apps and folders, and sends them to its own provider. The question allows it to
clean safe items without asking you again.

## How it decides what can go

Everything DiskWiz can delete has a rule in [`rules.toml`](rules.toml), with what is lost and what brings it back. Each
rule has one of three levels:

| Level | Meaning | Who may delete it |
| --- | --- | --- |
| safe | Files that tools made and can make again, sometimes with a download or a build, and what they leave behind: replaced versions, old temporary files, logs of build tools and coding agents, throwaway browser profiles | You, or an agent |
| review | Slower to get back, or you may still want it | You. An agent has to give the item by name, and is refused if nothing brings it back |
| manual | Your own files and data | DiskWiz never deletes these, it only shows them |

Safe includes the `node_modules` and `.venv` of projects you have not used for a week, and Docker images built more than a
week ago that no container uses, also old untagged versions of your own images. Do not clean right before you go offline.
One safe item deletes nothing: old conversations of coding agents are compressed in place, with the same content.

DiskWiz looks for things you put into such folders yourself, and keeps the folder if it finds some: a git checkout with
changes or commits of yours, or a notebook next to the packages in a `venv`. It cannot find everything. Changes you made to a package inside
`node_modules` go with it, and Docker volumes are judged by their name alone, which is why those need a review.

Right before something goes it is checked again:

- What one of your programs has open stays, as far as macOS lets DiskWiz look. It does not see the programs of other
  users or the system.
- Where a rule has an `idle` value, what changed in the last days stays. For a project that means its installed packages
  or its git history. Edits you have not committed do not count.
- Rules without it have no such wait, such as the npm cache and the Trash.

These are never touched:

- your keychain and the folders `.ssh`, `.gnupg`, `.aws` and `.password-store`
- the logins of your own browsers. Throwaway browser profiles that agents leave behind do go, with the logins in them
- iCloud Drive, everything in `~/Library/CloudStorage`, and synced folders in your home folder with a usual name, such as
  `~/Dropbox` or `~/Nextcloud`

DiskWiz does not notice other synced folders. If you sync Desktop and Documents with iCloud, or have a sync folder with a
name of your own, what you clean there also goes on your other devices.

## The command

```
diskwiz                              disk, memory, processor and open alerts
diskwiz scan                         what can go, by level
diskwiz clean --tier safe            shows what would go; add --apply to do it
diskwiz clean --only npm-cache       one item by name
diskwiz explain ~/.cache/uv          may this go, and what brings it back
diskwiz where ~                      the biggest folders
diskwiz hogs                         memory, processor and graphics by app
```

`diskwiz help` lists the rest, and `--json` gives the answers as JSON. `clean` and `stop` change nothing without
`--apply`; `startup on` and `startup off` work right away.

For an agent, set `DISKWIZ_AGENT=1`. DiskWiz then refuses what only a person may do: deleting items marked as lost for good,
stopping programs, and changing what starts at login. It also turns this on by itself when it runs inside a known coding
agent or without a terminal. It cannot know whether you agreed to a review item the agent names, so tell your agent to ask
you first. Tell it to put throwaway files in `~/.cache/agent-scratch` too: DiskWiz offers those to you after three days.

It keeps an index of your folders and updates it from the change log of macOS, so after the first look a scan
reads what changed and little else.

## Build it yourself

You need Rust and the Xcode Command Line Tools.

```sh
app/build.sh             # builds app/build/DiskWiz.app and DiskWiz.dmg
cargo test               # the engine
app/tests/run.sh         # the app's side of it
```

The first build makes a certificate of its own in `~/.local/share/diskwiz` and keeps it there, so macOS remembers the permissions of your
build. A copy you build yourself does not update itself.

`src` is the engine in Rust, `app/Sources` the app in SwiftUI, and `app/design/diskwiz.fig` the design.

## Changes and releases

Changes come in through pull requests, and `main` only takes them when the tests pass. To release, raise `version` in
`Cargo.toml`, run `cargo check` so `Cargo.lock` follows, and open a pull request with both. Once it is merged, GitHub
builds, signs and publishes that version, and every installed copy picks it up.

Linux and Windows are planned. For now DiskWiz runs on Macs only.

## Licence

[MIT](LICENSE)
