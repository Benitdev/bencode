# GPUI Kit shared controls and command palette

| Surface | Kit integration | Behavior to check |
| --- | --- | --- |
| Appearance and effort | SliderState drives the standard Slider and the custom spectrum through SliderTrack, SliderIndicator and SliderThumb. | Drag to both ends. Try arrows, Page Up, Page Down, Home and End. Verify the spoken effort level and reduced motion. |
| Tabs and EditorTabs | Both use Tab. The file strip uses Tabs for roving focus. The general strip keeps automatic activation and its moving marker. | Skip disabled tabs, scroll to a hidden tab, reorder a file, pin a preview and middle-click to close. |
| Color | ColorPickerState owns the committed color and hex input. ColorSwatch renders the preview. BenCode keeps hue through grays, alpha policy, the eyedropper and RGB and HSV fields. | Paste short and long hex with and without a hash. Check alpha on an opaque picker and a transparent swatch. |
| Date and time | DatePicker handles the shared field and open state actions. BenCode supplies calendar cells, hour and minute columns, typed digits and the minutes-only mode. | Test a disabled day, Escape, typing a time, Shift with arrows and scrolling inside the popup. |
| Select and MultiSelect | The controlled Select root exposes expansion and accessibility actions. Both retain the searchable virtual list and IME filter. | Filter with spaces. Toggle hidden choices and verify a single commit on close. |
| Menu and DropdownMenu | Button renders menu items and custom triggers. BenCode retains nested positioning, pointer movement into submenus and keyboard navigation. | Open a submenu diagonally. Check a disabled item and Escape. |
| Dialog, ConfirmDialog and PromptDialog | Shared DialogTitle, DialogDescription and DialogPopup slots use the existing focus trap and glass backdrop. | Tab through the prompt, submit once, cancel and verify focus returns. |
| Input and password fields | Browser authentication, Backlog, Jira, SSH challenges and the color hex field use InputState and Input. Connection secrets drop the editor on reset. | Retry a browser challenge, switch sites, verify the new password starts hidden and check that undo cannot restore the old value. |

The custom TextInput remains for editors, composition, filters and fields with custom validation, highlighting or IME behavior. Check Vietnamese composition and cancellation before migrating each remaining consumer.

## Command palette

Command owns the result list in command mode. The shared Quick Open input keeps keyboard focus. The app ranks in-scope commands, shows recents, switches modes on Tab and restores focus before dispatch. CommandItem carries display content only so confirmation reaches the catalog once. A query or ranked-order change replaces the Kit model. Moving selection reuses the measured rows.

Try switching between a file query with a line suffix and command mode. Verify key hints, hover, arrow wrapping, Enter and Escape. Run the isolated commands case in [performance.md](performance.md) to measure redraws.
