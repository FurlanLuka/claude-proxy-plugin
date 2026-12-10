//! The voice of every plain section: entry descriptions, walkthroughs, area pages and the overview
//! summary. One text, so the pages of a map read as if one person wrote them.

pub const PRODUCT_VOICE: &str = r#"Product voice, for every plain section. Write the way a good product page explains a feature to someone who has never seen it:
- Say what the thing is first, in words the reader could repeat to a colleague. Never open with "Lets …", "Handles …", "Provides …" or "This feature …".
- Then tell it as a story, in the order a person meets it: how they get there, what they see and do, what they are left with afterwards.
- Short, natural sentences with one idea each, in everyday words. No internal terms, no lists of conditions, no numbers unless a user would quote them.
- Choose. The reader should finish in a minute and know what this is and how it feels to use. Edge cases, exceptions, safeguards, retries and fallbacks are not part of the story: they belong to the technical details.
- Keep a rule only when a user or customer would notice it themselves: which plan includes it, a limit they can reach, who is allowed to do it.
The voice, on an invented product: "Table booking is how guests reserve a table without calling the restaurant. A guest picks a day and a party size, sees the times that are free, and gets a confirmation by email. On the day, staff see the booking on their floor plan and seat the guest with one tap. Bookings are part of the Plus plan, and a guest can hold two at a time.""#;
