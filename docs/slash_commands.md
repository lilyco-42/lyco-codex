# Slash commands

For an overview of Codex CLI slash commands, see [this documentation](https://developers.openai.com/codex/cli/slash-commands).

## Lyco

- Open `/model` or `/模型` and choose **DeepSeek Official** to enter a DeepSeek API key. Lyco saves it in the active Lyco home and selects `deepseek-flash` for new chats. `/provider deepseek` also accepts an existing `DEEPSEEK_API_KEY` environment variable.
- Run `/provider add <id> <base_url> <env_key> <model> [responses|chat]` to configure a provider. Enter the API key in the masked prompt. Use `chat` for providers that expose Chat Completions. Lyco uses the same tool-call loop for both protocols.
- Run `/skin list` to see the skin IDs and `/skin <id>` to switch immediately. For a custom skin, create `skins/<id>/skin.toml` under the Lyco home. The skin can supply its accent, OORDA colors and glyphs, backdrop and rain settings, and an optional `oorda_braille.txt`. Lyco remembers the directory ID across restarts.
