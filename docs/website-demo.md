# Recording demo videos for the website

**English** · [日本語](website-demo.ja.md)

Make four videos, one in each language on each platform: Windows in English and Japanese, and Mac in English and Japanese. Each video shows Gmail, Slack, Notion, and ChatGPT in that order. Use the video's language for the typed text, suggestions, and captions.

## Before recording

1. Set up dedicated recording accounts, browser profiles, and workspaces. Use fictional names, email addresses, profile images, organizations, and conversation histories. Use `example.com` for email addresses shown on screen. Check notifications, saved accounts, sidebars, and other tabs for real personal information before recording.
2. Use the same fictional person and project in all four videos. For example, set up demo memory for event coordinator Mina Aizawa (相沢ミナ) and Project Lighthouse (灯台). Include a concise, polite writing style and what Mina owns on the checklist. Use the same details in both languages.
3. Load the demo `MEMORY.md` in Tsuzuki on the recording machine. The default path is `%APPDATA%\Tsuzuki\MEMORY.md` on Windows and `~/Library/Application Support/Tsuzuki/MEMORY.md` on Mac. If you reuse an existing setup, back up the original memory and restore it after recording.
4. Increase display scaling or zoom in the browser or app before recording. Make the editor and suggestion large enough to read, and keep the original message visible in Gmail and Slack. Play a short test clip at the intended website embed width and at mobile width. Check that you can read the original message, the suggestion, and the inserted text.
5. If you use Computer Use, choose a recording method that leaves its cursor overlay out of the footage. Play back a test clip to check. If the overlay is visible, stop using Computer Use and record manually.

For the English videos, set the visible OS, browser, app, and Tsuzuki UI to English. Check the test clips and final exports for Japanese text in menus, notifications, tabs, account names, and input method indicators.

## Scenes to record

In each scene, type a short opening, hold Tsuzuki's suggestion on screen long enough to read, then press Tab to insert it. Keep the resulting text on screen. Record Gmail and Slack replies and the ChatGPT prompt as unsent drafts.

For automated input, see the instructions for your platform in the [GUI testing guide](gui-testing.md).

| App | What to show |
|---|---|
| Gmail | Draft a reply with the fictional request email visible. For example, the sender asks for the venue map by Thursday at 3 p.m., and the suggestion includes the map and the deadline. |
| Slack | Reply in a fictional thread. For example, a message says check-in has moved to the north entrance, and the suggestion uses the new entrance in the reply. |
| Notion | Start typing a checklist item on a fictional event planning page and insert the suggestion to complete the item. |
| ChatGPT | Start drafting a prompt for an event announcement and finish it with a suggestion that reflects the writing style or other details in the demo memory. |

Keep details that appear only in the original Gmail and Slack messages out of the demo memory and the typed opening. Use takes where the original message and the suggestion that reflects those details are both readable.

Stop recording if you find a bug, such as a missing suggestion, a suggestion on the wrong line, a suggestion that overlaps existing text, or an unexpected Tab insertion. Record the OS, app, Tsuzuki version, display scaling, and steps to reproduce. Resume recording after investigating and verifying the fix.

## Shared specifications

- **Length and sequence.** Aim for 30–40 seconds per video. Use an opening of about two seconds, then Gmail, Slack, Notion, and ChatGPT, followed by an ending of about three seconds. Use consistent transitions and allow enough time to read the suggestion and inserted text in each scene.
- **Showing the interaction.** Use the same sequence in each scene: type the opening, show the suggestion, press Tab, and show the inserted text. Keep the footage at normal speed from just before the suggestion appears through insertion. Use the same position and style for the Tab indicator. Frame Gmail and Slack so that viewers can read the original message and the suggestion together.
- **Framing and sound.** Choose an aspect ratio that fits the website embed and use it for all four videos. Keep the outer frame, editor position, apparent text size, and caption placement consistent. Export all four without audio and convey the action through the footage and captions.

## Editing and export

1. Assemble the four app clips. Keep the moment the suggestion appears and the moment Tab inserts it. Use the Tsuzuki brand icon in both the opening and the ending, with a different tagline on each. Include the website URL only in the ending.
2. Use the same design for the opening, ending, outer frame, and captions across all four videos. Caption each video in its own language. Keep captions clear of the original message, editor, caret, and suggestion.
3. Use a still from each video's opening for its thumbnail, with both the brand icon and tagline visible.
4. Play each export from start to finish at the intended embed width. Check text legibility, the distinction between the suggestion and the inserted text, captions, brand icon, and URL. Replace any takes that show real names, email addresses, profile images, notifications, or the Computer Use cursor overlay.
