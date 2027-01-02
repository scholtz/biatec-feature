// Package fakeedge serves flags over the real sync protocol, for tests.
package fakeedge

import (
	"fmt"
	"net"
	"sync"

	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/metadata"
	"google.golang.org/grpc/status"
	"google.golang.org/protobuf/encoding/protowire"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/structpb"
)

type codec struct{}

func (codec) Name() string                  { return "proto" }
func (codec) Marshal(v any) ([]byte, error) { return *v.(*[]byte), nil }
func (codec) Unmarshal(data []byte, v any) error {
	*v.(*[]byte) = append([]byte(nil), data...)
	return nil
}

// Edge is a fake edge.
type Edge struct {
	Address string
	// Options of the server, such as credentials.
	Options []grpc.ServerOption

	mu      sync.Mutex
	server  *grpc.Server
	flags   string
	context map[string]any
	refuse  codes.Code
	raw     []byte
	streams map[chan []byte]bool
	headers metadata.MD
	opened  int
}

// Start serves flags; without them the edge never sends any.
func Start(flags string, options ...grpc.ServerOption) (*Edge, error) {
	e := &Edge{Address: "127.0.0.1:0", flags: flags, streams: map[chan []byte]bool{}, Options: options}
	return e, e.Restart()
}

// Restart listens again on the same address.
func (e *Edge) Restart() error {
	listener, err := net.Listen("tcp", e.Address)
	if err != nil {
		return err
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	e.Address = listener.Addr().String()
	e.server = grpc.NewServer(append([]grpc.ServerOption{grpc.ForceServerCodec(codec{}), grpc.UnknownServiceHandler(e.serve)}, e.Options...)...)
	go func(server *grpc.Server) { _ = server.Serve(listener) }(e.server)
	return nil
}

// Stop closes the edge, as a lost connection does.
func (e *Edge) Stop() {
	e.mu.Lock()
	server := e.server
	e.server = nil
	e.mu.Unlock()
	if server != nil {
		server.Stop()
	}
}

func (e *Edge) message() []byte {
	if e.raw != nil {
		return e.raw
	}
	if e.flags == "" {
		return nil
	}
	b := protowire.AppendTag(nil, 1, protowire.BytesType)
	b = protowire.AppendString(b, e.flags)
	if e.context != nil {
		structure, err := structpb.NewStruct(e.context)
		if err != nil {
			panic(err)
		}
		text, err := proto.Marshal(structure)
		if err != nil {
			panic(err)
		}
		b = protowire.AppendBytes(protowire.AppendTag(b, 2, protowire.BytesType), text)
	}
	return b
}

func (e *Edge) serve(_ any, stream grpc.ServerStream) error {
	if method, _ := grpc.MethodFromServerStream(stream); method != "/flagd.sync.v1.FlagSyncService/SyncFlags" {
		return status.Error(codes.Unimplemented, method)
	}
	var request []byte
	if err := stream.RecvMsg(&request); err != nil {
		return err
	}
	updates := make(chan []byte, 16)
	e.mu.Lock()
	e.opened++
	e.headers, _ = metadata.FromIncomingContext(stream.Context())
	refuse, first := e.refuse, e.message()
	e.streams[updates] = true
	e.mu.Unlock()
	defer func() {
		e.mu.Lock()
		delete(e.streams, updates)
		e.mu.Unlock()
	}()
	if refuse != codes.OK {
		return status.Error(refuse, "the key is not valid")
	}
	if first != nil {
		updates <- first
	}
	for {
		select {
		case <-stream.Context().Done():
			return nil
		case message := <-updates:
			if message == nil {
				return nil
			}
			if err := stream.SendMsg(&message); err != nil {
				return err
			}
		}
	}
}

func (e *Edge) push(message []byte) {
	for stream := range e.streams {
		stream <- message
	}
}

// Change sends other flags, and keeps them for later streams.
func (e *Edge) Change(flags string) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.flags = flags
	e.push(e.message())
}

// SetContext sets the sync_context of later messages.
func (e *Edge) SetContext(context map[string]any) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.context = context
}

// SetRaw sends these bytes as the message from now on.
func (e *Edge) SetRaw(raw []byte) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.raw = raw
}

// Refuse answers later streams with this status; codes.OK ends that.
func (e *Edge) Refuse(code codes.Code) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.refuse = code
}

// End closes the open streams without an error.
func (e *Edge) End() {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.push(nil)
}

// Header is the value of a header of the last stream.
func (e *Edge) Header(name string) string {
	e.mu.Lock()
	defer e.mu.Unlock()
	if values := e.headers.Get(name); len(values) > 0 {
		return values[0]
	}
	return ""
}

// Streams tells how many streams were opened.
func (e *Edge) Streams() int {
	e.mu.Lock()
	defer e.mu.Unlock()
	return e.opened
}

// Dead is an address on which nothing listens.
func Dead() string {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		panic(fmt.Sprint(err))
	}
	address := listener.Addr().String()
	_ = listener.Close()
	return address
}
