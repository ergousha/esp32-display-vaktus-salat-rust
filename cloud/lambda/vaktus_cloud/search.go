package main

import (
	"strings"
	"unicode"
)

const (
	maxLocationResults = 7
	maxQueryRunes      = 24
)

// FilterLocations matches entries against query using case-insensitive,
// Turkish/Latin diacritic-folding substring search over both localized Name
// and English NameEn. Preserves upstream order and caps results at 1..=7.
func FilterLocations(entries []LocationEntry, query string, limit int) ([][2]string, bool) {
	if limit <= 0 || limit > maxLocationResults {
		limit = maxLocationResults
	}
	q := normalizeQuery(query)

	out := make([][2]string, 0, limit)
	truncated := false
	for _, e := range entries {
		if q != "" && !strings.Contains(normalizeText(e.Name), q) && !strings.Contains(normalizeText(e.NameEn), q) {
			continue
		}
		if len(out) == limit {
			truncated = true
			break
		}
		out = append(out, [2]string{strings.TrimSpace(e.ID), strings.TrimSpace(e.Name)})
	}
	return out, truncated
}

func normalizeQuery(q string) string {
	trimmed := strings.TrimSpace(q)
	if trimmed == "" {
		return ""
	}
	runes := []rune(trimmed)
	if len(runes) > maxQueryRunes {
		trimmed = string(runes[:maxQueryRunes])
	}
	return normalizeText(trimmed)
}

func normalizeText(s string) string {
	trimmed := strings.TrimSpace(s)
	var b strings.Builder
	b.Grow(len(trimmed))
	for _, r := range trimmed {
		b.WriteRune(unicode.ToUpper(foldRune(r)))
	}
	return b.String()
}

func foldRune(r rune) rune {
	switch r {
	case 'ı', 'İ', 'î', 'Î', 'ï', 'Ï', 'í', 'Í', 'ì', 'Ì':
		return 'i'
	case 'ş', 'Ş':
		return 's'
	case 'ğ', 'Ğ':
		return 'g'
	case 'ç', 'Ç':
		return 'c'
	case 'ö', 'Ö', 'ô', 'Ô', 'ó', 'Ó', 'ò', 'Ò', 'õ', 'Õ', 'ø', 'Ø':
		return 'o'
	case 'ü', 'Ü', 'û', 'Û', 'ú', 'Ú', 'ù', 'Ù':
		return 'u'
	case 'â', 'Â', 'á', 'Á', 'à', 'À', 'ä', 'Ä', 'ã', 'Ã', 'å', 'Å':
		return 'a'
	case 'é', 'É', 'è', 'È', 'ê', 'Ê', 'ë', 'Ë':
		return 'e'
	case 'ñ', 'Ñ':
		return 'n'
	default:
		return r
	}
}
