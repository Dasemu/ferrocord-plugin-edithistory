# Changelog

## 1.0.0

- Initial release: "Before: ..." line and "edited N×" badge on edited messages,
  last 3 versions per message, bounded LRU, optional persistence, scope and
  own-message filters, `/edithistory clear`.
- Deletions are never recorded; a delete event wipes everything stored for
  that message.
