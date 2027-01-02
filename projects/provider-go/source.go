package biatec

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"errors"
	"fmt"
	"io"
	"net"
	"strconv"
	"time"

	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/grpc/keepalive"
	"google.golang.org/grpc/metadata"
	"google.golang.org/grpc/status"
	"google.golang.org/protobuf/encoding/protowire"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/structpb"
)

// Snapshot is all flags of a project in the format of flagd, and what the edge adds to every
// evaluation.
type Snapshot struct {
	Flags   string
	Context map[string]any
}

// Failure says why the flags do not come.
type Failure struct {
	// Refused: the edge answered and said no. Otherwise it could not be reached.
	Refused bool
	// Fatal: the settings can never work.
	Fatal   bool
	Message string
}

// SourceListener takes what a FlagSource finds.
type SourceListener interface {
	Snapshot(Snapshot)
	Failure(Failure)
}

// FlagSource is where the flags come from. Tests replace it.
type FlagSource interface {
	// Watch delivers snapshots and failures until ctx is done, and then returns.
	Watch(ctx context.Context, listener SourceListener)
}

// TLSOptions turns TLS on.
type TLSOptions struct {
	// RootCertificates in PEM. Without them the certificates of the system are used.
	RootCertificates []byte
	// ServerName overrides the name the certificate has to be for.
	ServerName string
}

const (
	syncMethod = "/flagd.sync.v1.FlagSyncService/SyncFlags"
	// The flags of a large project; the default of 4 MiB would let it fail for good.
	maxMessage = 128 * 1024 * 1024
	// A stream that lasted this long was working: the next failure starts with the short pause.
	stableStream   = 10 * time.Second
	defaultBackoff = 500 * time.Millisecond
	maxBackoff     = 30 * time.Second
)

type grpcSource struct {
	address, key, project string
	tls                   *TLSOptions
	backoff, maxBackoff   time.Duration
}

// rawCodec hands the bytes of a message through. The two messages are read and written here, so
// that no generated code of flagd is registered: a second registration, by the flagd provider in
// the same application, would fail.
type rawCodec struct{}

func (rawCodec) Name() string { return "proto" }

func (rawCodec) Marshal(v any) ([]byte, error) { return *v.(*[]byte), nil }

func (rawCodec) Unmarshal(data []byte, v any) error {
	*v.(*[]byte) = append([]byte(nil), data...)
	return nil
}

// decodeSnapshot reads a SyncFlagsResponse.
func decodeSnapshot(data []byte) (Snapshot, error) {
	var snapshot Snapshot
	for len(data) > 0 {
		number, kind, n := protowire.ConsumeTag(data)
		if n < 0 {
			return snapshot, protowire.ParseError(n)
		}
		data = data[n:]
		if kind != protowire.BytesType || (number != 1 && number != 2) {
			if n = protowire.ConsumeFieldValue(number, kind, data); n < 0 {
				return snapshot, protowire.ParseError(n)
			}
			data = data[n:]
			continue
		}
		value, n := protowire.ConsumeBytes(data)
		if n < 0 {
			return snapshot, protowire.ParseError(n)
		}
		data = data[n:]
		if number == 1 {
			snapshot.Flags = string(value)
			continue
		}
		var structure structpb.Struct
		if err := proto.Unmarshal(value, &structure); err != nil {
			return snapshot, err
		}
		snapshot.Context = structure.AsMap()
	}
	return snapshot, nil
}

func printable(s string) bool {
	for i := 0; i < len(s); i++ {
		if s[i] < 0x20 || s[i] > 0x7e {
			return false
		}
	}
	return true
}

// settings checks what no attempt could succeed with.
func (s *grpcSource) settings() (credentials.TransportCredentials, metadata.MD, error) {
	host, port, err := net.SplitHostPort(s.address)
	if err != nil || host == "" {
		return nil, nil, fmt.Errorf("the address %q is not host:port", s.address)
	}
	if number, err := strconv.Atoi(port); err != nil || number < 1 || number > 65535 {
		return nil, nil, fmt.Errorf("the address %q has no port", s.address)
	}
	// A key from a file often ends with a line break, which a header cannot hold.
	key := trimKey(s.key)
	if !printable(key) {
		return nil, nil, errors.New("the key holds characters that a header cannot hold")
	}
	if !printable(s.project) {
		return nil, nil, errors.New("the project holds characters that a header cannot hold")
	}
	header := metadata.Pairs("authorization", "Bearer "+key)
	if s.project != "" {
		header.Set("flagd-selector", "flagSetId="+s.project)
	}
	if s.tls == nil {
		return insecure.NewCredentials(), header, nil
	}
	config, err := s.tls.config()
	if err != nil {
		return nil, nil, err
	}
	return credentials.NewTLS(config), header, nil
}

// config of TLS. Without root certificates of its own, RootCAs is nil: those of the system.
func (o *TLSOptions) config() (*tls.Config, error) {
	config := &tls.Config{MinVersion: tls.VersionTLS12, ServerName: o.ServerName}
	if o.RootCertificates != nil {
		config.RootCAs = x509.NewCertPool()
		if !config.RootCAs.AppendCertsFromPEM(o.RootCertificates) {
			return nil, errors.New("the root certificates cannot be read")
		}
	}
	return config, nil
}

func (s *grpcSource) Watch(ctx context.Context, listener SourceListener) {
	transport, header, err := s.settings()
	if err != nil {
		listener.Failure(Failure{Refused: true, Fatal: true, Message: "the settings cannot be used: " + err.Error()})
		return
	}
	pause := s.backoff
	for ctx.Err() == nil {
		opened := time.Now()
		failure := s.stream(ctx, transport, header, listener)
		if ctx.Err() != nil {
			return
		}
		if time.Since(opened) >= stableStream {
			pause = s.backoff
		}
		listener.Failure(failure)
		if failure.Fatal {
			return
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(pause):
		}
		pause = min(pause*2, s.maxBackoff)
	}
}

// stream holds one stream until it fails. Each attempt has a connection of its own, so that the
// pause between attempts is the one of the provider and not also one of gRPC.
func (s *grpcSource) stream(ctx context.Context, transport credentials.TransportCredentials, header metadata.MD, listener SourceListener) Failure {
	connection, err := grpc.NewClient("dns:///"+s.address,
		grpc.WithTransportCredentials(transport),
		grpc.WithKeepaliveParams(keepalive.ClientParameters{Time: 30 * time.Second, Timeout: 20 * time.Second}),
		grpc.WithDefaultCallOptions(grpc.MaxCallRecvMsgSize(maxMessage), grpc.ForceCodec(rawCodec{})))
	if err != nil {
		return Failure{Refused: true, Fatal: true, Message: "the settings cannot be used: " + err.Error()}
	}
	defer func() { _ = connection.Close() }()
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	stream, err := connection.NewStream(metadata.NewOutgoingContext(ctx, header), &grpc.StreamDesc{ServerStreams: true}, syncMethod)
	if err != nil {
		return failureOf(err)
	}
	// SyncFlagsRequest with nothing set. An error of sending shows when receiving.
	request := []byte{}
	_ = stream.SendMsg(&request)
	_ = stream.CloseSend()
	for {
		var message []byte
		if err := stream.RecvMsg(&message); err != nil {
			return failureOf(err)
		}
		snapshot, err := decodeSnapshot(message)
		if err != nil {
			return Failure{Message: "the edge sent a message that cannot be read: " + err.Error()}
		}
		listener.Snapshot(snapshot)
	}
}

func failureOf(err error) Failure {
	if errors.Is(err, io.EOF) {
		return Failure{Message: "the edge closed the stream"}
	}
	state := status.Convert(err)
	switch state.Code() {
	case codes.Unauthenticated, codes.PermissionDenied, codes.NotFound, codes.InvalidArgument:
		return Failure{Refused: true, Message: state.Message()}
	}
	return Failure{Message: state.Message()}
}
