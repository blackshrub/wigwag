// Makes a session folder the way whatsmeow programs (GOWA, WuzAPI, Evolution Go) keep it, with made-up people, and
// messages that only the keys in it can open. tests/it/moves.rs moves the folder and reads those messages.
//
//	go run . <folder>     writes whatsapp.db and sealed.json
package main

import (
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"time"

	"go.mau.fi/libsignal/ecc"
	"go.mau.fi/libsignal/groups"
	"go.mau.fi/libsignal/keys/identity"
	"go.mau.fi/libsignal/keys/prekey"
	"go.mau.fi/libsignal/protocol"
	"go.mau.fi/libsignal/session"
	"go.mau.fi/libsignal/util/optional"
	"go.mau.fi/util/random"
	"go.mau.fi/whatsmeow/proto/waAdv"
	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/store/sqlstore"
	"go.mau.fi/whatsmeow/types"
	waLog "go.mau.fi/whatsmeow/util/log"
	_ "modernc.org/sqlite"
)

var ctx = context.Background()

func must[T any](value T, err error) T {
	check(err)
	return value
}

func check(err error) {
	if err != nil {
		panic(err)
	}
}

// Sealed is one message that has not been read yet.
type Sealed struct {
	To     string `json:"to"`
	From   string `json:"from"`
	Group  string `json:"group,omitempty"`
	Kind   string `json:"kind"`
	Sealed []byte `json:"sealed"`
	Text   string `json:"text"`
}

func link(all *sqlstore.Container, phone, hidden, name string) *store.Device {
	device := all.NewDevice()
	id, lid := types.NewADJID(phone, 0, 7), types.JID{User: hidden, Device: 7, Server: types.HiddenUserServer}
	device.ID, device.LID, device.PushName, device.Platform = &id, lid, name, "smba"
	device.Account = &waAdv.ADVSignedDeviceIdentity{
		Details: []byte("made up"), AccountSignature: random.Bytes(64), AccountSignatureKey: random.Bytes(32), DeviceSignature: random.Bytes(64),
	}
	check(device.Save(ctx))
	return device
}

// The keys another person fetches from WhatsApp to write first.
func bundle(device *store.Device) *prekey.Bundle {
	keys := must(device.PreKeys.GetOrGenPreKeys(ctx, 5))
	check(device.PreKeys.MarkPreKeysAsUploaded(ctx, keys[3].KeyID))
	first := keys[0]
	return prekey.NewBundle(device.RegistrationID, 7, optional.NewOptionalUint32(first.KeyID), device.SignedPreKey.KeyID,
		ecc.NewDjbECPublicKey(*first.Pub), ecc.NewDjbECPublicKey(*device.SignedPreKey.Pub), *device.SignedPreKey.Signature,
		identity.NewKey(ecc.NewDjbECPublicKey(*device.IdentityKey.Pub)))
}

func write(from *store.Device, to types.JID, text string) protocol.CiphertextMessage {
	builder := session.NewBuilderFromSignal(from, to.SignalAddress(), store.SignalProtobufSerializer)
	return must(session.NewCipher(builder, to.SignalAddress()).Encrypt(ctx, []byte(text)))
}

func read(at *store.Device, from types.JID, message protocol.CiphertextMessage) string {
	builder := session.NewBuilderFromSignal(at, from.SignalAddress(), store.SignalProtobufSerializer)
	cipher := session.NewCipher(builder, from.SignalAddress())
	if first, ok := message.(*protocol.PreKeySignalMessage); ok {
		return string(must(cipher.DecryptMessage(ctx, first)))
	}
	return string(must(cipher.Decrypt(ctx, message.(*protocol.SignalMessage))))
}

func kind(message protocol.CiphertextMessage) string {
	if _, ok := message.(*protocol.PreKeySignalMessage); ok {
		return "pkmsg"
	}
	return "msg"
}

func main() {
	folder := os.Args[1]
	db := must(sql.Open("sqlite", "file:"+filepath.Join(folder, "whatsapp.db")+"?_pragma=foreign_keys(1)"))
	all := sqlstore.NewWithDB(db, "sqlite3", waLog.Noop)
	check(all.Upgrade(ctx))
	shop := link(all, "6281100001001", "100000000001001", "Kopi Senja")
	office := link(all, "6281100001002", "100000000001002", "Office")
	visitor := link(all, "6281100001003", "100000000001003", "Visitor")
	var sealed []Sealed
	keep := func(to *store.Device, from *store.Device, message protocol.CiphertextMessage, text string) {
		sealed = append(sealed, Sealed{To: to.ID.String(), From: from.LID.String(), Kind: kind(message), Sealed: message.Serialize(), Text: text})
	}

	// The office writes first, both talk for a while, and some messages are still on their way when the folder is moved.
	first := bundle(shop)
	check(session.NewBuilderFromSignal(office, shop.LID.SignalAddress(), store.SignalProtobufSerializer).ProcessBundle(ctx, first))
	read(shop, office.LID, write(office, shop.LID, "hello"))
	for i := range 6 {
		read(office, shop.LID, write(shop, office.LID, fmt.Sprintf("answer %d", i)))
		read(shop, office.LID, write(office, shop.LID, fmt.Sprintf("question %d", i)))
	}
	late := write(office, shop.LID, "sent early, arrives late")
	read(shop, office.LID, write(office, shop.LID, "overtakes it"))
	keep(shop, office, late, "sent early, arrives late")
	keep(shop, office, write(office, shop.LID, "written while the old gateway was off"), "written while the old gateway was off")

	// Somebody new who fetched keys of the shop earlier.
	keys := must(shop.PreKeys.GetOrGenPreKeys(ctx, 5))
	open := keys[len(keys)-1]
	unused := prekey.NewBundle(shop.RegistrationID, 7, optional.NewOptionalUint32(open.KeyID), shop.SignedPreKey.KeyID,
		ecc.NewDjbECPublicKey(*open.Pub), ecc.NewDjbECPublicKey(*shop.SignedPreKey.Pub), *shop.SignedPreKey.Signature,
		identity.NewKey(ecc.NewDjbECPublicKey(*shop.IdentityKey.Pub)))
	check(session.NewBuilderFromSignal(visitor, shop.LID.SignalAddress(), store.SignalProtobufSerializer).ProcessBundle(ctx, unused))
	keep(shop, visitor, write(visitor, shop.LID, "first message from somebody new"), "first message from somebody new")

	// A group: the office shared its key, one message is missing in the middle.
	group := "120363000000001001@g.us"
	name := protocol.NewSenderKeyName(group, office.LID.SignalAddress())
	shared := must(groups.NewGroupSessionBuilder(office, store.SignalProtobufSerializer).Create(ctx, name))
	at := groups.NewGroupSessionBuilder(shop, store.SignalProtobufSerializer)
	check(at.Process(ctx, name, shared))
	for i, text := range []string{"one", "two, still missing", "three", "four"} {
		writer := groups.NewGroupCipher(groups.NewGroupSessionBuilder(office, store.SignalProtobufSerializer), name, office)
		message := must(writer.Encrypt(ctx, []byte(text))).(*protocol.SenderKeyMessage)
		if i == 0 || i == 2 {
			reader := groups.NewGroupCipher(at, name, shop)
			must(reader.Decrypt(ctx, message))
			continue
		}
		sealed = append(sealed, Sealed{To: shop.ID.String(), From: office.LID.String(), Group: group, Kind: "skmsg", Sealed: message.SignedSerialize(), Text: text})
	}

	// What WhatsApp Web keeps besides sessions.
	check(shop.LIDs.PutLIDMapping(ctx, office.LID.ToNonAD(), office.ID.ToNonAD()))
	check(shop.LIDs.PutLIDMapping(ctx, shop.LID.ToNonAD(), shop.ID.ToNonAD()))
	check(shop.AppStateKeys.PutAppStateSyncKey(ctx, []byte{0, 0, 0, 0, 1, 2}, store.AppStateSyncKey{Data: random.Bytes(32), Fingerprint: []byte{8, 1}, Timestamp: 1766000000}))
	check(shop.AppState.PutAppStateVersion(ctx, "regular", 41, [128]byte(random.Bytes(128))))
	check(shop.AppState.PutAppStateMutationMACs(ctx, "regular", 41, []store.AppStateMutationMAC{{IndexMAC: random.Bytes(32), ValueMAC: random.Bytes(32)}}))
	check(shop.Contacts.PutContactName(ctx, office.ID.ToNonAD(), "The office", "The office"))
	must2(shop.Contacts.PutPushName(ctx, office.ID.ToNonAD(), "Office"))
	check(shop.ChatSettings.PutPinned(ctx, office.ID.ToNonAD(), true))
	check(shop.MsgSecrets.PutMessageSecret(ctx, office.ID.ToNonAD(), office.ID.ToNonAD(), "3EB0AAAAAAAAAAAAAA01", random.Bytes(32)))
	check(shop.PrivacyTokens.PutPrivacyTokens(ctx, store.PrivacyToken{User: office.LID.ToNonAD(), Token: random.Bytes(16), Timestamp: time.Unix(1766000000, 0)}))
	check(db.Close())
	check(os.WriteFile(filepath.Join(folder, "sealed.json"), append(must(json.MarshalIndent(sealed, "", " ")), '\n'), 0o644))
}

func must2(_ bool, _ string, err error) { check(err) }
