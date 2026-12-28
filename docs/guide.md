# Reading with Diurnal

Diurnal reads RSS, Atom and JSON Feed. Click a headline or press **Enter** to read the feed text offline. Diurnal stores up to 32,768 characters per story.

Some feeds include the whole story. Others give you a few lines. If the feed includes a link, choose **Read more** or press **f** to fetch the publisher’s page. If Diurnal can’t extract the article, the feed text stays available. Press **b** to open the link in your browser.

**Read more** keeps the lead photo and shows pictures near the text they illustrate. Images load as you scroll. Diurnal skips common ad slots, tracking pixels and unrelated page elements. Some pictures may be missing if the publisher requires JavaScript, blocks access or uses an unsupported format.

## Your first five feeds

On a fresh interactive launch, Diurnal loads the [starter feeds](../starter-feeds.opml). BBC World sits at the top level. Click the arrow next to **Technology** for Ars Technica and Hackaday, or **Science & Space** for NASA and NASA Images.

Existing libraries and first launches with `--add`, `--add-local`, `--import` or `--refresh-only` skip the samples. To add them later, download the OPML file above and import it with **i**.

## Manage your feeds

- **Add a feed** with **a** or the **+** button. Paste its feed URL and press **Enter**. The dialog shows the destination. Select a folder or a feed inside it first to subscribe there. Select Newsfeed for the top level. **Ctrl+U** clears the field.
- **Create a folder** with **c** in the Feeds sidebar. Press **Tab** to get there. Select Newsfeed for a top-level folder or a folder for a subfolder. Type a name and press **Enter**. The new folder is selected, so **a** adds a feed there.
- **Rename a folder** with **R** (Shift+R). Edit its name or press **Ctrl+U** to start over. Press **Enter** to save or **Esc** to cancel.
- **Delete a folder** with **d** then **y**. Its feeds and subfolders move up one level. A feed already there keeps its position and appears only once. Stars and read marks stay intact. If two folders would have the same name, rename one before deleting.
- **Reorder** a feed or folder with **Shift+↑/↓**, **K/J** or the sidebar arrows. It moves within its current folder even when the headlines have focus. Newsfeed and Saved stay at the top.
- **Remove** a feed from the selected folder with **d** then **y** in the sidebar. Removing the last copy stops refreshes and hides it from Newsfeed. Resubscribing restores the feed’s history and read marks.

A red feed name means the last refresh failed. Select it for details.

## Read and unread

A blue dot marks an unread story. Opening the story removes the dot and dims the headline. **U** marks it unread again. The counts update in every folder containing that feed.

While browsing, press **u** to show only unread stories. Open one and use **n** and **p** to move between stories. Read stories drop out of the filtered list when you return with **Esc**.

## Save for later

Press **s** on a headline or while reading to add a star. Press **s** again to remove it. Saving leaves the read status alone. In Saved, an unstarred headline stays selected so you can press **s** to restore it. Move away or press **Esc** to clear the row.

Open **★ Saved** below Newsfeed to see your most recent saves first. The sidebar shows the total. Press **o** to switch between oldest and newest saves. **u** filters Saved independently of your feeds.

At 200 stories, Saved offers to review the oldest. Press **o** to review or **Esc** to dismiss for this session. You can keep saving. [Change the reminder](settings.md) to any count or turn it off.

Saved keeps the feed text and any article link even if you remove the feed. While subscribed, you still get updates to the story from its feed. Pages fetched with **Read more** and cached images are temporary.

## Shortcuts

| Keys | Action |
| --- | --- |
| ? | Show or close help for the current view. Use ↑/↓ to scroll |
| Tab, ←/→, h/l | Switch between feeds and headlines |
| ↑/↓, k/j, mouse wheel | Move the selection or scroll a story |
| Home, End, PgUp, PgDn | Jump to either end or move eight rows |
| Enter or click | Expand a folder, select a feed or open a story |
| a | Subscribe |
| Shift+↑/↓, K/J | Reorder the selected feed or folder |
| c / R | Create a folder / rename the selected folder in the sidebar |
| d then y | Remove a feed or delete a folder and keep its contents |
| u | Switch between unread and all articles |
| U | Mark the selected or open story unread |
| s | Save or unsave the selected or open story |
| o | In Saved, switch between oldest and newest saves |
| m then y | Mark the selected section read. Newsfeed covers every feed |
| r | Refresh subscriptions |
| F5 | While browsing, [update Diurnal](install.md#update-or-remove) for the next launch |
| f or Enter in a story | Fetch the article when a link is available |
| n / p | While reading, open the next or previous story |
| b | While reading, open the article in your browser |
| i / e | Import or export OPML |
| Esc | Return to headlines or cancel a prompt |
| F2 | Show the [image mode](settings.md#images-and-layout) and, from 55 columns, draw time |
| q | Quit |

## Moving subscriptions between readers

Press **i** to import an OPML file. Diurnal preserves nested folders and lets the same feed appear in multiple folders. Reimporting merges subscriptions and keeps the order you set. Diurnal reports skipped URLs, including [local feeds](settings.md#network-and-privacy) that you need to add directly. Malformed XML or a file containing only invalid feeds stops the import.

Press **e** and enter a new filename to export subscriptions in sidebar order. OPML includes folders and URLs. Articles, stars and read marks stay in the [local library](settings.md#local-files). Feed URLs may contain private tokens, so Diurnal creates the export with owner-only permissions and refuses to overwrite a file.

After importing a backup, use `--add-local` again for private servers with ordinary DNS names. If the feed is already in a folder, this restores access and keeps its place in the sidebar.

You can also work from the command line. Export runs without opening the reader.

```sh
diurnal --add https://feeds.bbci.co.uk/news/rss.xml
diurnal --import "$HOME/Downloads/subscriptions.opml"
diurnal --export "$HOME/subscriptions.opml"
```

[Settings and storage](settings.md) · [Back to Diurnal](../README.md)
