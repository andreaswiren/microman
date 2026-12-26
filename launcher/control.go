package main

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"sync"
	"time"
)

type reply struct {
	ID             int             `json:"id"`
	Ready          bool            `json:"ready,omitempty"`
	Out            string          `json:"out,omitempty"`
	RC             *int            `json:"rc,omitempty"`
	Error          string          `json:"error,omitempty"`
	Result         json.RawMessage `json:"result,omitempty"`
	RebootRequired bool            `json:"rebootRequired,omitempty"`
}

// guestControl is the launcher's side of the root control channel.
type guestControl struct {
	mu      sync.Mutex
	conn    net.Conn
	next    int
	waiting map[int]chan json.RawMessage
	ready   chan struct{}
	once    sync.Once
}

func newGuestControl() *guestControl {
	return &guestControl{waiting: map[int]chan json.RawMessage{}, ready: make(chan struct{})}
}

func (g *guestControl) serve(conn net.Conn) {
	g.mu.Lock()
	g.conn = conn
	g.mu.Unlock()
	sc := bufio.NewScanner(conn)
	sc.Buffer(make([]byte, 64<<10), 4<<20)
	for sc.Scan() {
		var r reply
		if json.Unmarshal(sc.Bytes(), &r) != nil {
			continue
		}
		if r.Ready {
			g.once.Do(func() { close(g.ready) })
			continue
		}
		g.mu.Lock()
		ch := g.waiting[r.ID]
		g.mu.Unlock()
		if ch != nil {
			ch <- append(json.RawMessage(nil), sc.Bytes()...)
		}
	}
	conn.Close()
	g.mu.Lock()
	for id, ch := range g.waiting {
		close(ch)
		delete(g.waiting, id)
	}
	g.conn = nil
	g.mu.Unlock()
}

// call sends one request and streams its output. The raw final reply is returned.
func (g *guestControl) call(req map[string]any, out func(string)) (json.RawMessage, error) {
	g.mu.Lock()
	if g.conn == nil {
		g.mu.Unlock()
		return nil, errors.New("the VM is not ready yet")
	}
	g.next++
	id := g.next
	ch := make(chan json.RawMessage, 64)
	g.waiting[id] = ch
	req["id"] = id
	b, err := json.Marshal(req)
	if err == nil {
		_, err = g.conn.Write(append(b, '\n'))
	}
	g.mu.Unlock()
	defer func() {
		g.mu.Lock()
		delete(g.waiting, id)
		g.mu.Unlock()
	}()
	if err != nil {
		return nil, err
	}
	for raw := range ch {
		var r reply
		json.Unmarshal(raw, &r)
		if r.Out != "" && out != nil {
			out(r.Out)
		}
		if r.RC != nil {
			if r.Error != "" {
				return raw, errors.New(r.Error)
			}
			return raw, nil
		}
	}
	return nil, errors.New("the VM stopped before it answered")
}

// ---- the runner's own control socket, used by the manager and command line

type ctlRequest struct {
	Op   string         `json:"op"`
	Args map[string]any `json:"args,omitempty"`
}

// ctlCall sends one request to a running VM's launcher process.
func (s *Store) ctlCall(id string, req ctlRequest, timeout time.Duration, out func(string)) (json.RawMessage, error) {
	conn, err := net.DialTimeout("unix", filepath.Join(s.runDir(id), "launcher.sock"), 2*time.Second)
	if err != nil {
		return nil, fmt.Errorf("%s is not running", id)
	}
	defer conn.Close()
	if timeout > 0 {
		conn.SetDeadline(time.Now().Add(timeout))
	}
	if err := json.NewEncoder(conn).Encode(req); err != nil {
		return nil, err
	}
	dec := json.NewDecoder(conn)
	for {
		var r reply
		if err := dec.Decode(&r); err != nil {
			return nil, fmt.Errorf("the VM's launcher stopped answering: %w", err)
		}
		if r.Out != "" && out != nil {
			out(r.Out)
		}
		if r.RC != nil {
			if r.Error != "" {
				return r.Result, errors.New(r.Error)
			}
			return r.Result, nil
		}
	}
}

func listenUnix(path string) (net.Listener, error) {
	os.Remove(path) // left over from a crash; we hold the VM's lock
	return net.Listen("unix", path)
}

// ---- QMP

type qmp struct {
	mu     sync.Mutex
	conn   net.Conn
	resp   chan json.RawMessage
	events func(name string, data json.RawMessage)
}

func dialQMP(path string, wait time.Duration, events func(string, json.RawMessage)) (*qmp, error) {
	var conn net.Conn
	var err error
	for end := time.Now().Add(wait); ; time.Sleep(100 * time.Millisecond) {
		if conn, err = net.Dial("unix", path); err == nil {
			break
		}
		if time.Now().After(end) {
			return nil, err
		}
	}
	q := &qmp{conn: conn, resp: make(chan json.RawMessage, 1), events: events}
	go func() {
		defer close(q.resp)
		dec := json.NewDecoder(conn)
		for {
			var m struct {
				QMP    json.RawMessage `json:"QMP"`
				Event  string          `json:"event"`
				Data   json.RawMessage `json:"data"`
				Return json.RawMessage `json:"return"`
				Error  *struct{ Desc string }
			}
			var raw json.RawMessage
			if dec.Decode(&raw) != nil || json.Unmarshal(raw, &m) != nil {
				return
			}
			switch {
			case m.QMP != nil:
			case m.Event != "":
				if q.events != nil {
					q.events(m.Event, m.Data)
				}
			default:
				q.resp <- raw
			}
		}
	}()
	_, err = q.do("qmp_capabilities", nil)
	return q, err
}

func (q *qmp) do(command string, args any) (json.RawMessage, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	req := map[string]any{"execute": command}
	if args != nil {
		req["arguments"] = args
	}
	q.conn.SetWriteDeadline(time.Now().Add(5 * time.Second))
	if err := json.NewEncoder(q.conn).Encode(req); err != nil {
		return nil, err
	}
	select {
	case raw, ok := <-q.resp:
		if !ok {
			return nil, errors.New("QEMU closed its control socket")
		}
		var m struct {
			Return json.RawMessage `json:"return"`
			Error  *struct {
				Desc string `json:"desc"`
			} `json:"error"`
		}
		json.Unmarshal(raw, &m)
		if m.Error != nil {
			return nil, errors.New(m.Error.Desc)
		}
		return m.Return, nil
	case <-time.After(15 * time.Second):
		q.conn.Close()
		return nil, errors.New("QEMU did not answer")
	}
}
