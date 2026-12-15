package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"testing"
	"time"

	"github.com/aws/aws-lambda-go/events"
	"github.com/aws/aws-sdk-go-v2/aws"
	"github.com/aws/aws-sdk-go-v2/service/iotdataplane"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/s3/types"
	"github.com/aws/smithy-go"
)

// --- Shared fixture test for location search ---

type searchFixtureFile struct {
	Cases []struct {
		Name      string          `json:"name"`
		Entries   []LocationEntry `json:"entries"`
		Query     string          `json:"query"`
		Limit     int             `json:"limit"`
		Expected  [][2]string     `json:"expected"`
		Truncated bool            `json:"truncated"`
	} `json:"cases"`
}

func TestFilterLocationsSharedFixture(t *testing.T) {
	fixturePath := filepath.Join("..", "..", "..", "testdata", "location_search_cases.json")
	data, err := os.ReadFile(fixturePath)
	if err != nil {
		t.Fatalf("read shared fixture %s: %v", fixturePath, err)
	}
	var fixture searchFixtureFile
	if err := json.Unmarshal(data, &fixture); err != nil {
		t.Fatalf("parse shared fixture: %v", err)
	}
	if len(fixture.Cases) == 0 {
		t.Fatal("shared fixture has no cases")
	}

	for _, tc := range fixture.Cases {
		t.Run(tc.Name, func(t *testing.T) {
			got, truncated := FilterLocations(tc.Entries, tc.Query, tc.Limit)
			if truncated != tc.Truncated {
				t.Errorf("truncated = %v, want %v", truncated, tc.Truncated)
			}
			if len(got) == 0 && len(tc.Expected) == 0 {
				return
			}
			if !reflect.DeepEqual(got, tc.Expected) {
				t.Errorf("items = %#v, want %#v", got, tc.Expected)
			}
		})
	}
}

func TestFilterLocationsCapsLimitAndQueryLength(t *testing.T) {
	entries := make([]LocationEntry, 12)
	for i := range entries {
		entries[i] = LocationEntry{ID: string(rune('1' + i)), Name: "TEST CITY"}
	}
	got, truncated := FilterLocations(entries, "test", 50)
	if len(got) != 7 || !truncated {
		t.Fatalf("expected 7 items with truncated=true, got %d (truncated=%v)", len(got), truncated)
	}
	// Very long query truncated to 24 runes safely.
	longQ := "TEST CITY WITH WAY MORE THAN TWENTY FOUR CHARACTERS"
	got, _ = FilterLocations([]LocationEntry{{ID: "1", Name: "TEST CITY WITH WAY MORE THAN TWENTY FOUR CHARACTERS"}}, longQ, 7)
	if len(got) != 1 {
		t.Fatalf("expected long query prefix match, got %d", len(got))
	}
}

// --- Emushaf parsing & timezone extraction ---

func TestParseTZOffsetMin(t *testing.T) {
	cases := []struct {
		in   string
		want int
	}{
		{"2026-12-09T00:00:00.0000000+01:00", 60},
		{"2026-07-09T00:00:00+02:00", 120},
		{"2026-12-14T00:00:00.0000000+03:00", 180},
		{"2026-12-14T00:00:00+00:00", 0},
		{"2026-12-14T00:00:00Z", 0},
		{"2026-12-14T00:00:00+05:30", 330},
		{"2026-12-14T00:00:00-05:00", -300},
	}
	for _, tc := range cases {
		got, err := parseTZOffsetMin(tc.in)
		if err != nil {
			t.Fatalf("parseTZOffsetMin(%q): %v", tc.in, err)
		}
		if got != tc.want {
			t.Errorf("parseTZOffsetMin(%q) = %d, want %d", tc.in, got, tc.want)
		}
	}
}

func TestEmushafClientSendsUserAgentAndBuildsCompactPack(t *testing.T) {
	var seenUA string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		seenUA = r.Header.Get("User-Agent")
		switch r.URL.Path {
		case "/vakitler/13877":
			_, _ = w.Write([]byte(`[
				{"MiladiTarihKisa":"09.12.2026","MiladiTarihUzunIso8601":"2026-12-09T00:00:00.0000000+01:00","HicriTarihKisa":"30.6.1448","Imsak":"06:33","Gunes":"08:37","Ogle":"12:39","Ikindi":"14:16","Aksam":"16:35","Yatsi":"18:21","GreenwichOrtalamaZamani":3.0},
				{"MiladiTarihKisa":"09.01.2027","MiladiTarihUzunIso8601":"2027-01-09T00:00:00.0000000+01:00","HicriTarihKisa":"1.8.1448","Imsak":"06:51","Gunes":"08:48","Ogle":"12:48","Ikindi":"14:32","Aksam":"16:50","Yatsi":"18:35","GreenwichOrtalamaZamani":3.0}
			]`))
		case "/ilceler/721":
			_, _ = w.Write([]byte(`[{"IlceAdi":"HAARLEM","IlceAdiEn":"HAARLEM","IlceID":"13877"}]`))
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	client := NewEmushafClient(srv.URL)
	pack, _, err := client.FetchPrayers(context.Background(), "13877")
	if err != nil {
		t.Fatalf("FetchPrayers: %v", err)
	}
	if seenUA != emushafUserAgent {
		t.Errorf("User-Agent = %q, want %q", seenUA, emushafUserAgent)
	}
	if pack.ValidFrom != "2026-12-09" || pack.ValidUntil != "2027-01-09" {
		t.Errorf("valid range = %s..%s", pack.ValidFrom, pack.ValidUntil)
	}
	if pack.V != prayerPackVersion {
		t.Errorf("pack.V = %d, want %d", pack.V, prayerPackVersion)
	}
	if len(pack.D) != 2 || pack.D[0].Gunes != "08:37" || pack.D[0].TZOffsetMin != 60 {
		t.Errorf("unexpected rows: %#v", pack.D)
	}

	locs, err := client.FetchLocations(context.Background(), "districts", "721")
	if err != nil {
		t.Fatalf("FetchLocations: %v", err)
	}
	if len(locs) != 1 || locs[0].ID != "13877" || locs[0].Name != "HAARLEM" {
		t.Errorf("unexpected locations: %#v", locs)
	}
}

// --- In-memory S3 + IoT mocks for Cache and Handler ---

type memObj struct {
	data    []byte
	lastMod time.Time
	tagging string
}

type mockS3 struct {
	objs map[string]memObj
	now  time.Time
}

func (m *mockS3) GetObject(_ context.Context, in *s3.GetObjectInput, _ ...func(*s3.Options)) (*s3.GetObjectOutput, error) {
	o, ok := m.objs[aws.ToString(in.Key)]
	if !ok {
		return nil, &types.NoSuchKey{Message: aws.String("not found")}
	}
	lm := o.lastMod
	return &s3.GetObjectOutput{
		Body:         io.NopCloser(bytes.NewReader(o.data)),
		LastModified: &lm,
	}, nil
}

func (m *mockS3) PutObject(_ context.Context, in *s3.PutObjectInput, _ ...func(*s3.Options)) (*s3.PutObjectOutput, error) {
	key := aws.ToString(in.Key)
	if aws.ToString(in.IfNoneMatch) == "*" {
		if _, exists := m.objs[key]; exists {
			return nil, &smithy.GenericAPIError{Code: "PreconditionFailed", Message: "already exists"}
		}
	}
	data, err := io.ReadAll(in.Body)
	if err != nil {
		return nil, err
	}
	m.objs[key] = memObj{
		data:    data,
		lastMod: m.now,
		tagging: aws.ToString(in.Tagging),
	}
	return &s3.PutObjectOutput{}, nil
}

type mockUpstream struct {
	prayerCalls   int
	locationCalls int
	prayerPack    PrayerPack
	prayerRaw     []byte
	prayerErr     error
	locations     []LocationEntry
	locationErr   error
}

func (m *mockUpstream) FetchPrayers(_ context.Context, _ string) (PrayerPack, []byte, error) {
	m.prayerCalls++
	return m.prayerPack, m.prayerRaw, m.prayerErr
}

func (m *mockUpstream) FetchLocations(_ context.Context, _, _ string) ([]LocationEntry, error) {
	m.locationCalls++
	return m.locations, m.locationErr
}

type publishedMsg struct {
	topic   string
	retain  bool
	payload []byte
}

type mockIoT struct {
	msgs []publishedMsg
}

func (m *mockIoT) Publish(_ context.Context, in *iotdataplane.PublishInput, _ ...func(*iotdataplane.Options)) (*iotdataplane.PublishOutput, error) {
	m.msgs = append(m.msgs, publishedMsg{
		topic:   aws.ToString(in.Topic),
		retain:  in.Retain,
		payload: append([]byte(nil), in.Payload...),
	})
	return &iotdataplane.PublishOutput{}, nil
}

func TestCachePrayersReadThroughArchiveAndStaleFallback(t *testing.T) {
	now := time.Date(2026, 12, 15, 12, 0, 0, 0, time.UTC)
	store := &mockS3{objs: map[string]memObj{}, now: now}
	up := &mockUpstream{
		prayerPack: PrayerPack{
			V:          prayerPackVersion,
			ID:         "13877",
			ValidFrom:  "2026-12-09",
			ValidUntil: "2027-01-09",
			D: []PrayerDayRow{{
				Date: "15.12.2026", HijriDate: "6.7.1448",
				Imsak: "06:38", Gunes: "08:42", Ogle: "12:41", Ikindi: "14:17", Aksam: "16:36", Yatsi: "18:22",
				TZOffsetMin: 60,
			}},
		},
		prayerRaw: []byte(`[{"raw":"first"}]`),
	}
	cache := &Cache{Bucket: "vaktus-data-test", S3: store, Upstream: up}

	// 1) Cache miss -> fetches upstream, writes current.json and archive/2026-12-15.json
	pack, err := cache.GetPrayers(context.Background(), "13877", now)
	if err != nil {
		t.Fatalf("first GetPrayers: %v", err)
	}
	if up.prayerCalls != 1 || pack.ID != "13877" {
		t.Fatalf("expected 1 upstream call, got %d", up.prayerCalls)
	}
	arch, ok := store.objs["prayers/13877/archive/2026-12-15.json"]
	if !ok || arch.tagging != "archive=true" {
		t.Fatalf("archive missing or untagged: %#v", arch)
	}

	// 2) Cache hit (valid_until 2027-01-09 >= 2026-12-15 + 14d = 2026-12-29) -> no upstream call
	if _, err := cache.GetPrayers(context.Background(), "13877", now); err != nil {
		t.Fatalf("second GetPrayers: %v", err)
	}
	if up.prayerCalls != 1 {
		t.Fatalf("expected cache hit (1 upstream call), got %d", up.prayerCalls)
	}

	// 3) Stale-while-revalidate: 2026-12-30 (< 14d left), upstream fails -> serves stale S3 copy
	later := time.Date(2026, 12, 30, 12, 0, 0, 0, time.UTC)
	up.prayerErr = errors.New("502 bad gateway")
	stalePack, err := cache.GetPrayers(context.Background(), "13877", later)
	if err != nil {
		t.Fatalf("stale fallback failed: %v", err)
	}
	if up.prayerCalls != 2 || stalePack.ValidUntil != "2027-01-09" {
		t.Fatalf("expected stale pack on upstream error, got calls=%d pack=%#v", up.prayerCalls, stalePack)
	}

	// 4) Legacy v1 S3 cache entry triggers an immediate upstream refresh to v2.
	up.prayerErr = nil
	store.objs["prayers/13877/current.json"] = memObj{
		data:    []byte(`{"v":1,"id":"13877","valid_from":"2026-12-09","valid_until":"2027-01-09","d":[["15.12.2026","6.7.1448","06:38","12:41","14:17","16:36","18:22",60]]}`),
		lastMod: now,
	}
	upgraded, err := cache.GetPrayers(context.Background(), "13877", now)
	if err != nil {
		t.Fatalf("v1 upgrade fetch failed: %v", err)
	}
	if up.prayerCalls != 3 || upgraded.V != prayerPackVersion || upgraded.D[0].Gunes != "08:42" {
		t.Fatalf("expected v2 upgrade from upstream, got calls=%d pack=%#v", up.prayerCalls, upgraded)
	}
}

func TestHandlerSQSEndToEnd(t *testing.T) {
	now := time.Date(2026, 12, 15, 12, 0, 0, 0, time.UTC)
	store := &mockS3{objs: map[string]memObj{}, now: now}
	up := &mockUpstream{
		prayerPack: PrayerPack{
			V: prayerPackVersion, ID: "9541", ValidFrom: "2026-12-14", ValidUntil: "2027-01-14",
			D: []PrayerDayRow{{
				Date: "15.12.2026", HijriDate: "6.7.1448",
				Imsak: "06:42", Gunes: "08:15", Ogle: "13:04", Ikindi: "15:22", Aksam: "17:43", Yatsi: "19:10",
				TZOffsetMin: 180,
			}},
		},
		prayerRaw: []byte(`[]`),
		locations: []LocationEntry{
			{ID: "13877", Name: "HAARLEM", NameEn: "HAARLEM"},
			{ID: "13801", Name: "AMSTERDAM", NameEn: "AMSTERDAM"},
		},
	}
	iot := &mockIoT{}
	h := &Handler{
		Cache: &Cache{Bucket: "vaktus-data-test", S3: store, Upstream: up},
		IoT:   iot,
		Now:   func() time.Time { return now },
	}

	ev := events.SQSEvent{
		Records: []events.SQSMessage{
			{Body: `{"kind":"prayers","thing":"38182B8456F4","district_id":"9541","have_until":""}`},
			{Body: `{"kind":"location","thing":"38182B8456F4","req":4,"level":"districts","parent":"721","q":"haar","limit":7}`},
		},
	}
	if err := h.HandleSQSEvent(context.Background(), ev); err != nil {
		t.Fatalf("HandleSQSEvent: %v", err)
	}
	if len(iot.msgs) != 2 {
		t.Fatalf("expected 2 published messages, got %d", len(iot.msgs))
	}

	// Prayers must be retained.
	if iot.msgs[0].topic != "cmd/38182B8456F4/prayers" || !iot.msgs[0].retain {
		t.Errorf("unexpected prayer publish: topic=%s retain=%v", iot.msgs[0].topic, iot.msgs[0].retain)
	}
	// Location must NOT be retained and returns 1 match.
	if iot.msgs[1].topic != "cmd/38182B8456F4/location" || iot.msgs[1].retain {
		t.Errorf("unexpected location publish: topic=%s retain=%v", iot.msgs[1].topic, iot.msgs[1].retain)
	}
	var locResp locationOKResponse
	if err := json.Unmarshal(iot.msgs[1].payload, &locResp); err != nil {
		t.Fatalf("decode location response: %v", err)
	}
	if locResp.Req != 4 || len(locResp.Items) != 1 || locResp.Items[0][0] != "13877" {
		t.Errorf("unexpected location response: %#v", locResp)
	}

	// Upstream error on prayers must NEVER be retained!
	up.prayerErr = errors.New("timeout")
	iot.msgs = nil
	errEv := events.SQSEvent{
		Records: []events.SQSMessage{
			{Body: `{"kind":"prayers","thing":"38182B8456F4","district_id":"99999"}`},
		},
	}
	if err := h.HandleSQSEvent(context.Background(), errEv); err != nil {
		t.Fatalf("HandleSQSEvent error case: %v", err)
	}
	if len(iot.msgs) != 1 || iot.msgs[0].retain {
		t.Fatalf("error response must be published with retain=false: %#v", iot.msgs)
	}
	var errPack PrayerPack
	if err := json.Unmarshal(iot.msgs[0].payload, &errPack); err != nil || errPack.Error != "upstream_unavailable" {
		t.Errorf("unexpected error payload: %s", string(iot.msgs[0].payload))
	}
}
