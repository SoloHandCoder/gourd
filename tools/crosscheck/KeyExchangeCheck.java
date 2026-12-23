import java.io.*;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.*;
import java.security.spec.*;
import java.util.*;
import javax.crypto.Cipher;
import net.minecraft.util.crypto.*;

/**
 * Checks Gourd's login encryption against the official classes, playing the client.
 *
 *   KeyExchangeCheck vectors PROTOCOL      prints fixed test vectors for crypto.rs
 *   KeyExchangeCheck HOST PORT PROTOCOL    logs in to an online_mode server whose discovery_url accepts everyone
 *
 * Compile and run with the client jar and its libraries on the class path.
 */
public class KeyExchangeCheck {
    static final String NAME = "Tester";
    static InputStream in;
    static OutputStream out;

    public static void main(String[] a) throws Exception {
        if (a[0].equals("vectors")) vectors(Integer.parseInt(a[1]));
        else login(a[0], Integer.parseInt(a[1]), Integer.parseInt(a[2]));
    }

    static void vectors(int protocol) throws Exception {
        byte[] sa = new byte[32], sb = new byte[32];
        for (int i = 0; i < 32; i++) { sa[i] = (byte) (i + 1); sb[i] = (byte) (200 - i); }
        KeyPair server = pair(sa), client = pair(sb);
        long salt = -0x123456789ABCDEFL;
        SessionKeyExchange x = new SessionKeyExchange(new SessionCommonInfo(protocol, salt, true), SessionKeyExchange.DEFAULT_CLIENT_SIDE, NAME, client);
        SessionKeys k = x.createSessionKeys(new PublicPeerInfo(server.getPublic(), "server"));
        System.out.println("server key " + hex(server.getPublic().getEncoded()));
        System.out.println("client key " + hex(client.getPublic().getEncoded()));
        System.out.println("signature  " + hex(k.computeIntegrityDigest()));
        System.out.println("server id  " + k.computeKeysAuthenticationDigest());
        StreamCryptoUtils.IVPair iv = new StreamCryptoUtils.IVGenerator(k.computeIntegrityDigest()).generatePair();
        byte[] text = "The quick brown fox jumps over the lazy dog".getBytes(StandardCharsets.UTF_8);
        var side = SessionKeyExchange.DEFAULT_CLIENT_SIDE;
        System.out.println("to server  " + hex(StreamCryptoUtils.getCipher(1, k.outboundStreamKey(side), iv.clientToServer()).update(text)));
        System.out.println("to client  " + hex(StreamCryptoUtils.getCipher(1, k.inboundStreamKey(side), iv.serverToClient()).update(text)));
    }

    /** Key pair from fixed private bytes: the generator takes them from its random source. */
    static KeyPair pair(byte[] secret) {
        return SessionKeyExchange.createKeyPair(new SecureRandom() {
            @Override public void nextBytes(byte[] b) { System.arraycopy(secret, 0, b, 0, b.length); }
        });
    }

    static void login(String host, int port, int protocol) throws Exception {
        Socket s = new Socket(host, port);
        s.setSoTimeout(5000);
        in = s.getInputStream();
        out = s.getOutputStream();
        var p = packet(0);
        varint(p, protocol); string(p, host); p.writeShort(port); varint(p, 2);
        send(p);
        p = packet(0);
        string(p, NAME); p.writeLong(0); p.writeLong(0);
        send(p);

        DataInputStream d = receive(1); // key
        long salt = d.readLong();
        String serverId = new String(d.readNBytes(varint(d)), StandardCharsets.UTF_8);
        PublicKey serverKey = KeyFactory.getInstance("XDH").generatePublic(new X509EncodedKeySpec(d.readNBytes(varint(d))));
        boolean auth = d.readBoolean();
        SessionKeyExchange x = SessionKeyExchange.createClientSide(NAME, protocol, salt, auth);
        SessionKeys k = x.createSessionKeys(new PublicPeerInfo(serverKey, serverId));
        System.out.println("server id " + k.computeKeysAuthenticationDigest());
        p = packet(1);
        byte[] own = x.publicKey().getEncoded();
        varint(p, own.length); p.write(own);
        byte[] digest = k.computeIntegrityDigest();
        p.write(digest); // always 32 bytes, so without a length
        send(p);

        d = receive(6); // apply options
        if (d.readByte() != 1) throw new IllegalStateException("expected encryption");
        send(packet(5)); // options applied
        var iv = new StreamCryptoUtils.IVGenerator(digest).generatePair();
        var side = SessionKeyExchange.DEFAULT_CLIENT_SIDE;
        Cipher dec = StreamCryptoUtils.getCipher(2, k.inboundStreamKey(side), iv.serverToClient());
        Cipher enc = StreamCryptoUtils.getCipher(1, k.outboundStreamKey(side), iv.clientToServer());
        InputStream rawIn = in;
        OutputStream rawOut = out;
        in = new InputStream() {
            @Override public int read() throws IOException {
                int b = rawIn.read();
                return b < 0 ? b : dec.update(new byte[] {(byte) b})[0] & 255;
            }
        };
        out = new OutputStream() {
            @Override public void write(int b) throws IOException { write(new byte[] {(byte) b}); }
            @Override public void write(byte[] b, int o, int n) throws IOException { rawOut.write(enc.update(b, o, n)); }
        };
        int id;
        do {
            d = receive(-1);
            id = varint(d);
            if (id == 0) throw new IllegalStateException("refused");
        } while (id != 2); // skips set compression
        UUID uuid = new UUID(d.readLong(), d.readLong());
        System.out.println("logged in as " + new String(d.readNBytes(varint(d)), StandardCharsets.UTF_8) + " " + uuid + ", " + varint(d) + " properties");
        send(packet(3)); // acknowledged
        in.read(); // the server starts the configuration phase only if it understood the encrypted answer
        System.out.println("OK");
        s.close();
    }

    static class Packet extends DataOutputStream {
        final ByteArrayOutputStream body;
        Packet(ByteArrayOutputStream body) { super(body); this.body = body; }
    }
    static Packet packet(int id) throws IOException {
        var p = new Packet(new ByteArrayOutputStream());
        varint(p, id);
        return p;
    }
    static void send(Packet p) throws IOException {
        var all = new ByteArrayOutputStream();
        varint(new DataOutputStream(all), p.body.size());
        p.body.writeTo(all);
        out.write(all.toByteArray());
        out.flush();
    }
    static DataInputStream receive(int expect) throws IOException {
        var d = new DataInputStream(new ByteArrayInputStream(in.readNBytes(varint(new DataInputStream(in)))));
        if (expect >= 0) {
            int id = varint(d);
            if (id != expect) throw new IllegalStateException("packet " + id + " instead of " + expect + ": " + new String(d.readAllBytes()));
        }
        return d;
    }
    static int varint(DataInputStream d) throws IOException {
        int v = 0;
        for (int i = 0; ; i += 7) {
            int b = d.readUnsignedByte();
            v |= (b & 127) << i;
            if (b < 128) return v;
        }
    }
    static void varint(DataOutputStream d, int v) throws IOException {
        for (; (v & ~127) != 0; v >>>= 7) d.write(v & 127 | 128);
        d.write(v);
    }
    static void string(DataOutputStream d, String s) throws IOException {
        byte[] b = s.getBytes(StandardCharsets.UTF_8);
        varint(d, b.length);
        d.write(b);
    }
    static String hex(byte[] b) { return HexFormat.of().formatHex(b); }
}
