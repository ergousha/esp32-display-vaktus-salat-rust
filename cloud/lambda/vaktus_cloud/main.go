package main

import (
	"context"
	"encoding/json"
	"fmt"
	"log/slog"
	"os"
	"regexp"
	"strings"
	"time"

	"github.com/aws/aws-lambda-go/events"
	"github.com/aws/aws-lambda-go/lambda"
	"github.com/aws/aws-sdk-go-v2/aws"
	"github.com/aws/aws-sdk-go-v2/config"
	"github.com/aws/aws-sdk-go-v2/service/iotdataplane"
	"github.com/aws/aws-sdk-go-v2/service/s3"
)

var thingNamePattern = regexp.MustCompile(`^[A-Za-z0-9_-]{1,64}$`)

// IoTPublisher publishes MQTT messages back to a device over AWS IoT Data Plane.
type IoTPublisher interface {
	Publish(ctx context.Context, params *iotdataplane.PublishInput, optFns ...func(*iotdataplane.Options)) (*iotdataplane.PublishOutput, error)
}

type sqsRequest struct {
	Kind       string `json:"kind"`
	Thing      string `json:"thing"`
	DistrictID string `json:"district_id,omitempty"`
	HaveUntil  string `json:"have_until,omitempty"`
	Req        uint32 `json:"req,omitempty"`
	Level      string `json:"level,omitempty"`
	Parent     string `json:"parent,omitempty"`
	Q          string `json:"q,omitempty"`
	Limit      int    `json:"limit,omitempty"`
}

type locationResponse struct {
	Req       uint32      `json:"req"`
	Items     [][2]string `json:"items,omitempty"`
	Truncated bool        `json:"truncated,omitempty"`
	Error     string      `json:"error,omitempty"`
}

// locationOKResponse guarantees `"items":[]` (never omitted or null) on success.
type locationOKResponse struct {
	Req       uint32      `json:"req"`
	Items     [][2]string `json:"items"`
	Truncated bool        `json:"truncated"`
}

// Handler processes SQS messages routed from the vaktus_prayers and vaktus_location IoT rules.
type Handler struct {
	Cache *Cache
	IoT   IoTPublisher
	Now   func() time.Time
	Log   *slog.Logger
}

func (h *Handler) nowUTC() time.Time {
	if h.Now != nil {
		return h.Now().UTC()
	}
	return time.Now().UTC()
}

func (h *Handler) logger() *slog.Logger {
	if h.Log != nil {
		return h.Log
	}
	return slog.Default()
}

func (h *Handler) HandleSQSEvent(ctx context.Context, event events.SQSEvent) error {
	for _, record := range event.Records {
		if err := h.handleMessage(ctx, []byte(record.Body)); err != nil {
			// Return error only for transient IoT publish failures so SQS can retry.
			return err
		}
	}
	return nil
}

func (h *Handler) handleMessage(ctx context.Context, body []byte) error {
	var req sqsRequest
	if err := json.Unmarshal(body, &req); err != nil {
		h.logger().Warn("dropping malformed SQS message", "err", err)
		return nil
	}
	if !thingNamePattern.MatchString(req.Thing) {
		h.logger().Warn("dropping request with invalid thing name", "thing", req.Thing)
		return nil
	}

	switch req.Kind {
	case "prayers":
		return h.handlePrayers(ctx, req)
	case "location":
		return h.handleLocation(ctx, req)
	default:
		h.logger().Warn("dropping request with unknown kind", "kind", req.Kind, "thing", req.Thing)
		return nil
	}
}

func (h *Handler) handlePrayers(ctx context.Context, req sqsRequest) error {
	topic := fmt.Sprintf("cmd/%s/prayers", req.Thing)
	if !IsValidID(req.DistrictID) {
		h.logger().Warn("invalid district_id", "thing", req.Thing, "district_id", req.DistrictID)
		return h.publishJSON(ctx, topic, PrayerPack{
			V:     prayerPackVersion,
			ID:    req.DistrictID,
			Error: "invalid_district_id",
		}, false)
	}

	pack, err := h.Cache.GetPrayers(ctx, req.DistrictID, h.nowUTC())
	if err != nil {
		h.logger().Error("failed to resolve prayers", "thing", req.Thing, "district_id", req.DistrictID, "err", err)
		// Never retain error payloads: keep the last valid retained pack intact.
		return h.publishJSON(ctx, topic, PrayerPack{
			V:     prayerPackVersion,
			ID:    req.DistrictID,
			Error: "upstream_unavailable",
		}, false)
	}

	h.logger().Info("publishing prayer pack", "thing", req.Thing, "district_id", pack.ID, "valid_until", pack.ValidUntil, "days", len(pack.D))
	return h.publishJSON(ctx, topic, pack, true)
}

func (h *Handler) handleLocation(ctx context.Context, req sqsRequest) error {
	topic := fmt.Sprintf("cmd/%s/location", req.Thing)
	entries, err := h.Cache.GetLocations(ctx, req.Level, req.Parent, h.nowUTC())
	if err != nil {
		h.logger().Warn("failed to resolve locations", "thing", req.Thing, "level", req.Level, "parent", req.Parent, "err", err)
		return h.publishJSON(ctx, topic, locationResponse{
			Req:   req.Req,
			Error: "upstream_unavailable",
		}, false)
	}

	items, truncated := FilterLocations(entries, req.Q, req.Limit)
	h.logger().Info("publishing location results", "thing", req.Thing, "req", req.Req, "level", req.Level, "matches", len(items), "truncated", truncated)
	return h.publishJSON(ctx, topic, locationOKResponse{
		Req:       req.Req,
		Items:     items,
		Truncated: truncated,
	}, false)
}

func (h *Handler) publishJSON(ctx context.Context, topic string, payload any, retain bool) error {
	data, err := json.Marshal(payload)
	if err != nil {
		return err
	}
	_, err = h.IoT.Publish(ctx, &iotdataplane.PublishInput{
		Topic:   aws.String(topic),
		Qos:     1,
		Retain:  retain,
		Payload: data,
	})
	if err != nil {
		return fmt.Errorf("iot publish %s: %w", topic, err)
	}
	return nil
}

func main() {
	logger := slog.New(slog.NewJSONHandler(os.Stdout, nil))
	slog.SetDefault(logger)

	bucket := strings.TrimSpace(os.Getenv("DATA_BUCKET"))
	endpoint := strings.TrimSpace(os.Getenv("IOT_ENDPOINT"))
	if bucket == "" || endpoint == "" {
		logger.Error("DATA_BUCKET and IOT_ENDPOINT must be set")
		os.Exit(1)
	}

	ctx := context.Background()
	cfg, err := config.LoadDefaultConfig(ctx)
	if err != nil {
		logger.Error("load aws config", "err", err)
		os.Exit(1)
	}

	s3Client := s3.NewFromConfig(cfg)
	iotClient := iotdataplane.NewFromConfig(cfg, func(o *iotdataplane.Options) {
		o.BaseEndpoint = aws.String("https://" + strings.TrimPrefix(endpoint, "https://"))
	})

	handler := &Handler{
		Cache: &Cache{
			Bucket:   bucket,
			S3:       s3Client,
			Upstream: NewEmushafClient(os.Getenv("EMUSHAF_BASE_URL")),
			Log:      logger,
		},
		IoT: iotClient,
		Log: logger,
	}

	lambda.Start(handler.HandleSQSEvent)
}
