# imagine-agent

A Buzz custom harness with no LLM behind it. Each `@imagine` mention runs the
[imagine](../grok-imagine-cli) CLI (Grok Imagine) and posts the image or video it
saves, with its `.json` sidecar, back to the channel.

## Install

```powershell
.\install.ps1 -ImagineSource ..\grok-imagine-cli\dist
```

This builds the agent, copies it next to `imagine.exe` in
`%LOCALAPPDATA%\Programs\imagine`, and writes `imagine.json` to Buzz's
`custom_harnesses` folder. Add `-App prod` for the installed Buzz. Re-run it after
`just reset`.

## The panel

Mentioning an `@imagine` agent shows a panel in the message box. Its menus come
from imagine's `models.ini` and `presets.ini` and are rebuilt whenever Buzz reads
the panel.

- **Image:** Model, Aspect ratio, Resolution, number of images (1–10), Quality,
  Preset. Attached images are all sent, in order; Auto aspect and resolution
  follow the first.
- **Video:** Model, First frame (with images attached), Aspect ratio ("From frame"
  once a frame is picked), Resolution, Duration (1–15s), Voice, Preset.
  - With two or more images, every image is also a reference; references cap the
    video at 720p.
  - With a video attached: Extend (by 2–10s) or Edit, on Video 1.0.
  - Images and a video can't be sent together.
- **Repo:** saves the result and its sidecar to a channel repository.

In the prompt, `@image3` names the third attachment and becomes `<IMAGE_2>`;
`@eve` names a voice and becomes `<AUDIO_n>` with `--voice eve`.

## The panel on the relay

When it runs as an agent, imagine-agent also publishes its panel to the relay, for
clients that can't read Buzz Desktop's `custom_harnesses` folder (the web
client). The event:

- kind `30078` (NIP-78 application data), signed with the agent's own key
  through `buzz raw publish`, so each agent identity has one current panel;
- tags `["d", "buzz-composer"]`, `["harness", "imagine"]` and an `alt` text;
- content `{"v": 1, "harness": "imagine", "label": "Imagine", "composer": {…}}`,
  where `composer` is the block `install.ps1` writes into `imagine.json`, built
  from the `models.ini` and `presets.ini` beside imagine, minus the `refresh` commands only Desktop can run.

It is rebuilt every 30 seconds and published again only when it
changes. A client reads it with
`{"kinds": [30078], "authors": [<agent pubkey>], "#d": ["buzz-composer"]}`
and sends requests the same way the Desktop panel does: the prompt as the text
and the settings in the hidden `["buzz-composer", "imagine", json]` tag.
`IMAGINE_AGENT_PUBLISH_MENU=0` turns publishing off.

## Typed commands

Without the panel, the message is an imagine command line:

```
@imagine gen a red fox --aspect 16:9 --repo assets/
```

Every imagine flag except `--output` and `--proxy` passes through; `--repo` is the
agent's own. `--image`, `--src` and `--ref` take only `<repo>:<path>` from a
repository bound to the channel: a local path or URL is refused, since the agent
can read every Folder of every channel it is in.
Attached images go to `generate` as `--image`, the first to `video` as its frame,
and an attached video to `video-extend` / `video-edit` as `--src`.

## Activity

Every command a turn runs (the imagine CLI, `buzz`, `git`) is reported as an
ACP tool call: its command line and stdin, then its output and exit code, each
cut at 16 KB. buzz-acp passes them to the owner, encrypted, and the web app's
Activity tab shows them. Commands outside a turn (the panel refresh) aren't
reported.

## Environment

| Variable | Default |
|---|---|
| `IMAGINE_CLI` | `imagine.exe` beside the agent, else `imagine` on `PATH` |
| `BUZZ_CLI` | `buzz` on `PATH` |
| `IMAGINE_HARNESS_FILE` | the harness file naming this exe |
| `IMAGINE_AGENT_PUBLISH_MENU` | `1`; `0` stops publishing the panel to the relay |
