package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"regexp"
	"strings"
	"time"
)

const (
	defaultEmushafBaseURL = "https://ezanvakti.emushaf.net"
	emushafUserAgent      = "vaktus-cloud/1.0 (+https://github.com/ergousha/esp32-display-vaktus-salat-rust)"
	emushafTimeout        = 5 * time.Second
	maxUpstreamBodyBytes  = 512 * 1024
	prayerPackVersion     = 2
)

var numericIDPattern = regexp.MustCompile(`^[0-9]{1,8}$`)

// IsValidID checks that an Ezan Vakti country/city/district ID matches ^[0-9]{1,8}$.
func IsValidID(id string) bool {
	return numericIDPattern.MatchString(id)
}

// PrayerDayRow matches the compact 9-element JSON tuple expected by the ESP32 firmware:
// [MiladiTarihKisa, HicriTarihKisa, Imsak, Gunes, Ogle, Ikindi, Aksam, Yatsi, tz_offset_min].
type PrayerDayRow struct {
	Date        string
	HijriDate   string
	Imsak       string
	Gunes       string
	Ogle        string
	Ikindi      string
	Aksam       string
	Yatsi       string
	TZOffsetMin int
}

func (r PrayerDayRow) MarshalJSON() ([]byte, error) {
	return json.Marshal([]any{
		r.Date,
		r.HijriDate,
		r.Imsak,
		r.Gunes,
		r.Ogle,
		r.Ikindi,
		r.Aksam,
		r.Yatsi,
		r.TZOffsetMin,
	})
}

func (r *PrayerDayRow) UnmarshalJSON(data []byte) error {
	var raw []json.RawMessage
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	if len(raw) != 9 {
		return fmt.Errorf("expected 9 elements in prayer day row, got %d", len(raw))
	}
	fields := []*string{&r.Date, &r.HijriDate, &r.Imsak, &r.Gunes, &r.Ogle, &r.Ikindi, &r.Aksam, &r.Yatsi}
	for i, dst := range fields {
		if err := json.Unmarshal(raw[i], dst); err != nil {
			return fmt.Errorf("row[%d]: %w", i, err)
		}
	}
	if err := json.Unmarshal(raw[8], &r.TZOffsetMin); err != nil {
		return fmt.Errorf("row[8]: %w", err)
	}
	return nil
}

// PrayerPack is the compact prayer-time payload published to cmd/<thing>/prayers.
type PrayerPack struct {
	V          int            `json:"v"`
	ID         string         `json:"id"`
	ValidFrom  string         `json:"valid_from,omitempty"`
	ValidUntil string         `json:"valid_until,omitempty"`
	D          []PrayerDayRow `json:"d,omitempty"`
	Error      string         `json:"error,omitempty"`
}

// LocationEntry is a normalized row from /ulkeler, /sehirler/{id}, or /ilceler/{id}.
type LocationEntry struct {
	ID     string `json:"id"`
	Name   string `json:"name"`
	NameEn string `json:"name_en,omitempty"`
}

type emushafPrayerDay struct {
	MiladiTarihKisa        string `json:"MiladiTarihKisa"`
	MiladiTarihUzunIso8601 string `json:"MiladiTarihUzunIso8601"`
	HicriTarihKisa         string `json:"HicriTarihKisa"`
	Imsak                  string `json:"Imsak"`
	Gunes                  string `json:"Gunes"`
	Ogle                   string `json:"Ogle"`
	Ikindi                 string `json:"Ikindi"`
	Aksam                  string `json:"Aksam"`
	Yatsi                  string `json:"Yatsi"`
}

type emushafLocationRow struct {
	UlkeAdi    string `json:"UlkeAdi"`
	UlkeAdiEn  string `json:"UlkeAdiEn"`
	UlkeID     string `json:"UlkeID"`
	SehirAdi   string `json:"SehirAdi"`
	SehirAdiEn string `json:"SehirAdiEn"`
	SehirID    string `json:"SehirID"`
	IlceAdi    string `json:"IlceAdi"`
	IlceAdiEn  string `json:"IlceAdiEn"`
	IlceID     string `json:"IlceID"`
}

// UpstreamFetcher fetches live data from ezanvakti.emushaf.net.
type UpstreamFetcher interface {
	FetchPrayers(ctx context.Context, districtID string) (PrayerPack, []byte, error)
	FetchLocations(ctx context.Context, level, parent string) ([]LocationEntry, error)
}

// EmushafClient talks to ezanvakti.emushaf.net over HTTPS with a <= 5s timeout.
type EmushafClient struct {
	BaseURL string
	HTTP    *http.Client
}

func NewEmushafClient(baseURL string) *EmushafClient {
	base := strings.TrimRight(strings.TrimSpace(baseURL), "/")
	if base == "" {
		base = defaultEmushafBaseURL
	}
	return &EmushafClient{
		BaseURL: base,
		HTTP: &http.Client{
			Timeout: emushafTimeout,
		},
	}
}

func (c *EmushafClient) get(ctx context.Context, path string) ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, c.BaseURL+path, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", emushafUserAgent)
	req.Header.Set("Accept", "application/json")

	resp, err := c.HTTP.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()

	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("emushaf %s returned HTTP %d", path, resp.StatusCode)
	}
	body, err := io.ReadAll(io.LimitReader(resp.Body, maxUpstreamBodyBytes+1))
	if err != nil {
		return nil, err
	}
	if len(body) > maxUpstreamBodyBytes {
		return nil, fmt.Errorf("emushaf %s body exceeded %d bytes", path, maxUpstreamBodyBytes)
	}
	return body, nil
}

func (c *EmushafClient) FetchPrayers(ctx context.Context, districtID string) (PrayerPack, []byte, error) {
	if !IsValidID(districtID) {
		return PrayerPack{}, nil, fmt.Errorf("invalid district_id %q", districtID)
	}
	raw, err := c.get(ctx, "/vakitler/"+districtID)
	if err != nil {
		return PrayerPack{}, nil, err
	}
	pack, err := buildPrayerPack(districtID, raw)
	if err != nil {
		return PrayerPack{}, nil, err
	}
	return pack, raw, nil
}

func (c *EmushafClient) FetchLocations(ctx context.Context, level, parent string) ([]LocationEntry, error) {
	var path string
	switch level {
	case "countries":
		if parent != "" {
			return nil, fmt.Errorf("countries level requires empty parent, got %q", parent)
		}
		path = "/ulkeler"
	case "cities":
		if !IsValidID(parent) {
			return nil, fmt.Errorf("invalid city parent %q", parent)
		}
		path = "/sehirler/" + parent
	case "districts":
		if !IsValidID(parent) {
			return nil, fmt.Errorf("invalid district parent %q", parent)
		}
		path = "/ilceler/" + parent
	default:
		return nil, fmt.Errorf("invalid location level %q", level)
	}

	raw, err := c.get(ctx, path)
	if err != nil {
		return nil, err
	}
	return parseLocationEntries(raw)
}

func buildPrayerPack(districtID string, raw []byte) (PrayerPack, error) {
	var days []emushafPrayerDay
	if err := json.Unmarshal(raw, &days); err != nil {
		return PrayerPack{}, fmt.Errorf("decode emushaf prayers: %w", err)
	}
	if len(days) == 0 {
		return PrayerPack{}, errors.New("emushaf returned empty prayer list")
	}

	rows := make([]PrayerDayRow, 0, len(days))
	var validFrom, validUntil string
	for _, d := range days {
		isoDate, err := dmyToISO(d.MiladiTarihKisa)
		if err != nil {
			return PrayerPack{}, fmt.Errorf("parse MiladiTarihKisa %q: %w", d.MiladiTarihKisa, err)
		}
		tzMin, err := parseTZOffsetMin(d.MiladiTarihUzunIso8601)
		if err != nil {
			return PrayerPack{}, fmt.Errorf("parse MiladiTarihUzunIso8601 %q: %w", d.MiladiTarihUzunIso8601, err)
		}
		if validFrom == "" || isoDate < validFrom {
			validFrom = isoDate
		}
		if validUntil == "" || isoDate > validUntil {
			validUntil = isoDate
		}
		rows = append(rows, PrayerDayRow{
			Date:        strings.TrimSpace(d.MiladiTarihKisa),
			HijriDate:   strings.TrimSpace(d.HicriTarihKisa),
			Imsak:       strings.TrimSpace(d.Imsak),
			Gunes:       strings.TrimSpace(d.Gunes),
			Ogle:        strings.TrimSpace(d.Ogle),
			Ikindi:      strings.TrimSpace(d.Ikindi),
			Aksam:       strings.TrimSpace(d.Aksam),
			Yatsi:       strings.TrimSpace(d.Yatsi),
			TZOffsetMin: tzMin,
		})
	}

	return PrayerPack{
		V:          prayerPackVersion,
		ID:         districtID,
		ValidFrom:  validFrom,
		ValidUntil: validUntil,
		D:          rows,
	}, nil
}

func dmyToISO(dmy string) (string, error) {
	t, err := time.Parse("02.01.2006", strings.TrimSpace(dmy))
	if err != nil {
		return "", err
	}
	return t.Format("2006-01-02"), nil
}

// parseTZOffsetMin extracts the signed UTC offset in minutes from emushaf's
// MiladiTarihUzunIso8601 field (e.g. "2026-12-09T00:00:00.0000000+01:00" -> 60).
func parseTZOffsetMin(iso8601 string) (int, error) {
	s := strings.TrimSpace(iso8601)
	if s == "" {
		return 0, errors.New("empty ISO8601 timestamp")
	}
	t, err := time.Parse(time.RFC3339Nano, s)
	if err != nil {
		return 0, err
	}
	_, offsetSecs := t.Zone()
	return offsetSecs / 60, nil
}

func parseLocationEntries(raw []byte) ([]LocationEntry, error) {
	var rows []emushafLocationRow
	if err := json.Unmarshal(raw, &rows); err != nil {
		return nil, fmt.Errorf("decode emushaf locations: %w", err)
	}
	out := make([]LocationEntry, 0, len(rows))
	for _, r := range rows {
		id := firstNonEmpty(r.IlceID, r.SehirID, r.UlkeID)
		name := firstNonEmpty(r.IlceAdi, r.SehirAdi, r.UlkeAdi)
		nameEn := firstNonEmpty(r.IlceAdiEn, r.SehirAdiEn, r.UlkeAdiEn)
		if id == "" || strings.TrimSpace(name) == "" {
			continue
		}
		out = append(out, LocationEntry{
			ID:     strings.TrimSpace(id),
			Name:   name,
			NameEn: nameEn,
		})
	}
	return out, nil
}

func firstNonEmpty(vals ...string) string {
	for _, v := range vals {
		if strings.TrimSpace(v) != "" {
			return v
		}
	}
	return ""
}
