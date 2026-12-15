package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"time"

	"github.com/aws/aws-sdk-go-v2/aws"
	"github.com/aws/aws-sdk-go-v2/service/s3"
	"github.com/aws/aws-sdk-go-v2/service/s3/types"
	"github.com/aws/smithy-go"
)

const (
	prayerFreshDays  = 14
	locationCacheTTL = 90 * 24 * time.Hour
)

// S3Store is the minimal S3 surface needed by the cache, mocked in unit tests.
type S3Store interface {
	GetObject(ctx context.Context, params *s3.GetObjectInput, optFns ...func(*s3.Options)) (*s3.GetObjectOutput, error)
	PutObject(ctx context.Context, params *s3.PutObjectInput, optFns ...func(*s3.Options)) (*s3.PutObjectOutput, error)
}

type cachedPrayerObject struct {
	PrayerPack
	FetchedAt string `json:"fetched_at"`
}

// Cache implements S3 read-through caching + historical archiving + stale-while-revalidate.
type Cache struct {
	Bucket   string
	S3       S3Store
	Upstream UpstreamFetcher
	Log      *slog.Logger
}

func (c *Cache) logger() *slog.Logger {
	if c.Log != nil {
		return c.Log
	}
	return slog.Default()
}

// GetPrayers returns a compact PrayerPack for districtID. If S3 current.json has
// valid_until >= (todayUTC + 14 days), it serves straight from S3. Otherwise it
// fetches from emushaf, updates current.json, archives the raw payload under
// prayers/<id>/archive/<YYYY-MM-DD>.json without overwriting, and falls back to
// any stale S3 copy if emushaf fails.
func (c *Cache) GetPrayers(ctx context.Context, districtID string, nowUTC time.Time) (PrayerPack, error) {
	if !IsValidID(districtID) {
		return PrayerPack{}, fmt.Errorf("invalid district_id %q", districtID)
	}

	currentKey := fmt.Sprintf("prayers/%s/current.json", districtID)
	thresholdISO := nowUTC.UTC().AddDate(0, 0, prayerFreshDays).Format("2006-01-02")

	var stale *PrayerPack
	if body, _, err := c.getObject(ctx, currentKey); err == nil {
		var cached cachedPrayerObject
		if err := json.Unmarshal(body, &cached); err == nil && cached.V == prayerPackVersion && len(cached.D) > 0 {
			if cached.ValidUntil >= thresholdISO {
				return cached.PrayerPack, nil
			}
			p := cached.PrayerPack
			stale = &p
		}
	} else if !isNotFound(err) {
		c.logger().Warn("s3 get prayers failed", "key", currentKey, "err", err)
	}

	pack, raw, err := c.Upstream.FetchPrayers(ctx, districtID)
	if err != nil {
		if stale != nil {
			c.logger().Warn("upstream prayers failed, serving stale cache", "district_id", districtID, "valid_until", stale.ValidUntil, "err", err)
			return *stale, nil
		}
		return PrayerPack{}, err
	}

	cached := cachedPrayerObject{
		PrayerPack: pack,
		FetchedAt:  nowUTC.UTC().Format(time.RFC3339),
	}
	if payload, err := json.Marshal(cached); err == nil {
		if err := c.putObject(ctx, currentKey, payload, "", false); err != nil {
			c.logger().Warn("s3 put current prayers failed", "key", currentKey, "err", err)
		}
	}

	archiveKey := fmt.Sprintf("prayers/%s/archive/%s.json", districtID, nowUTC.UTC().Format("2006-01-02"))
	if err := c.putObject(ctx, archiveKey, raw, "archive=true", true); err != nil && !isPreconditionFailed(err) {
		c.logger().Warn("s3 put archive prayers failed", "key", archiveKey, "err", err)
	}

	return pack, nil
}

// GetLocations returns the lazy-cached location list for (level, parent).
// Entries are cached in S3 for 90 days; upstream errors fall back to any stale
// S3 copy (stale-while-revalidate).
func (c *Cache) GetLocations(ctx context.Context, level, parent string, nowUTC time.Time) ([]LocationEntry, error) {
	key, err := locationCacheKey(level, parent)
	if err != nil {
		return nil, err
	}

	var stale []LocationEntry
	if body, lastMod, err := c.getObject(ctx, key); err == nil {
		var entries []LocationEntry
		if err := json.Unmarshal(body, &entries); err == nil && len(entries) > 0 {
			if !lastMod.IsZero() && nowUTC.UTC().Sub(lastMod.UTC()) <= locationCacheTTL {
				return entries, nil
			}
			stale = entries
		}
	} else if !isNotFound(err) {
		c.logger().Warn("s3 get locations failed", "key", key, "err", err)
	}

	entries, err := c.Upstream.FetchLocations(ctx, level, parent)
	if err != nil {
		if len(stale) > 0 {
			c.logger().Warn("upstream locations failed, serving stale cache", "key", key, "err", err)
			return stale, nil
		}
		return nil, err
	}

	if payload, err := json.Marshal(entries); err == nil {
		if err := c.putObject(ctx, key, payload, "", false); err != nil {
			c.logger().Warn("s3 put locations failed", "key", key, "err", err)
		}
	}

	return entries, nil
}

func locationCacheKey(level, parent string) (string, error) {
	switch level {
	case "countries":
		if parent != "" {
			return "", fmt.Errorf("countries requires empty parent, got %q", parent)
		}
		return "locations/countries.json", nil
	case "cities":
		if !IsValidID(parent) {
			return "", fmt.Errorf("invalid city parent %q", parent)
		}
		return fmt.Sprintf("locations/cities/%s.json", parent), nil
	case "districts":
		if !IsValidID(parent) {
			return "", fmt.Errorf("invalid district parent %q", parent)
		}
		return fmt.Sprintf("locations/districts/%s.json", parent), nil
	default:
		return "", fmt.Errorf("invalid location level %q", level)
	}
}

func (c *Cache) getObject(ctx context.Context, key string) ([]byte, time.Time, error) {
	out, err := c.S3.GetObject(ctx, &s3.GetObjectInput{
		Bucket: aws.String(c.Bucket),
		Key:    aws.String(key),
	})
	if err != nil {
		return nil, time.Time{}, err
	}
	defer out.Body.Close()

	body, err := io.ReadAll(io.LimitReader(out.Body, maxUpstreamBodyBytes))
	if err != nil {
		return nil, time.Time{}, err
	}
	var lastMod time.Time
	if out.LastModified != nil {
		lastMod = *out.LastModified
	}
	return body, lastMod, nil
}

func (c *Cache) putObject(ctx context.Context, key string, data []byte, tagging string, createOnly bool) error {
	in := &s3.PutObjectInput{
		Bucket:      aws.String(c.Bucket),
		Key:         aws.String(key),
		Body:        bytes.NewReader(data),
		ContentType: aws.String("application/json"),
	}
	if tagging != "" {
		in.Tagging = aws.String(tagging)
	}
	if createOnly {
		in.IfNoneMatch = aws.String("*")
	}
	_, err := c.S3.PutObject(ctx, in)
	return err
}

func isNotFound(err error) bool {
	var noSuchKey *types.NoSuchKey
	if errors.As(err, &noSuchKey) {
		return true
	}
	var apiErr smithy.APIError
	if errors.As(err, &apiErr) {
		code := apiErr.ErrorCode()
		return code == "NoSuchKey" || code == "NotFound"
	}
	return false
}

func isPreconditionFailed(err error) bool {
	var apiErr smithy.APIError
	if errors.As(err, &apiErr) {
		return apiErr.ErrorCode() == "PreconditionFailed"
	}
	return false
}
