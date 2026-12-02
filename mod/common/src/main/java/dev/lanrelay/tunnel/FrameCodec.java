package dev.lanrelay.tunnel;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParseException;
import com.google.gson.Strictness;
import com.google.gson.stream.JsonReader;
import com.google.gson.stream.JsonToken;

import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.StringReader;
import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CharsetDecoder;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;

/**
 * Control-port framing from PROTOCOL.md: {@code u32 big-endian length N (1..=65536) | N bytes UTF-8 JSON object}.
 * <p>
 * Decoding is strict: N = 0, N > 65536, invalid UTF-8, invalid/non-strict JSON, trailing data after the
 * object, a non-object root, or a missing/non-string {@code "type"} field all raise {@link ProtocolException}.
 * Callers close the connection on that exception. Unknown fields are preserved and ignored by callers.
 */
public final class FrameCodec {
    public static final int MAX_FRAME_LENGTH = 65536;

    // serializeNulls: hello must carry "token": null when no token is configured.
    private static final Gson GSON = new GsonBuilder().serializeNulls().disableHtmlEscaping().create();

    private FrameCodec() {
    }

    /** Thrown for any framing or JSON violation; the connection must be closed. */
    public static final class ProtocolException extends IOException {
        public ProtocolException(String message) {
            super(message);
        }

        public ProtocolException(String message, Throwable cause) {
            super(message, cause);
        }
    }

    /** Encodes a frame (length prefix + JSON bytes). */
    public static byte[] encode(JsonObject message) throws ProtocolException {
        requireType(message);
        byte[] json = GSON.toJson(message).getBytes(StandardCharsets.UTF_8);
        if (json.length == 0 || json.length > MAX_FRAME_LENGTH) {
            throw new ProtocolException("Frame length out of range: " + json.length);
        }
        ByteBuffer buf = ByteBuffer.allocate(4 + json.length); // big-endian by default
        buf.putInt(json.length);
        buf.put(json);
        return buf.array();
    }

    /** Encodes and writes one frame, then flushes. Callers must serialize concurrent writers. */
    public static void write(OutputStream out, JsonObject message) throws IOException {
        out.write(encode(message));
        out.flush();
    }

    /**
     * Reads exactly one frame. Never reads past the end of the frame, so the stream can be handed over
     * to raw byte piping afterwards if it is not buffered.
     *
     * @throws EOFException      if the stream ends cleanly before a new frame starts or mid-frame
     * @throws ProtocolException on any framing/JSON violation
     */
    public static JsonObject read(InputStream in) throws IOException {
        DataInputStream din = in instanceof DataInputStream d ? d : new DataInputStream(in);
        long length = Integer.toUnsignedLong(din.readInt());
        if (length == 0 || length > MAX_FRAME_LENGTH) {
            throw new ProtocolException("Invalid frame length: " + length);
        }
        byte[] payload = new byte[(int) length];
        din.readFully(payload);
        return decodePayload(payload);
    }

    /** Decodes a frame payload (without the length prefix). */
    public static JsonObject decodePayload(byte[] payload) throws ProtocolException {
        if (payload.length == 0 || payload.length > MAX_FRAME_LENGTH) {
            throw new ProtocolException("Invalid frame length: " + payload.length);
        }
        String text;
        try {
            CharsetDecoder decoder = StandardCharsets.UTF_8.newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT);
            text = decoder.decode(ByteBuffer.wrap(payload)).toString();
        } catch (CharacterCodingException e) {
            throw new ProtocolException("Frame is not valid UTF-8", e);
        }

        JsonElement root;
        try (JsonReader reader = new JsonReader(new StringReader(text))) {
            reader.setStrictness(Strictness.STRICT);
            root = GSON.fromJson(reader, JsonElement.class);
            if (reader.peek() != JsonToken.END_DOCUMENT) {
                throw new ProtocolException("Trailing data after JSON object");
            }
        } catch (JsonParseException | IOException | IllegalStateException e) {
            if (e instanceof ProtocolException pe) {
                throw pe;
            }
            throw new ProtocolException("Frame is not valid JSON: " + e.getMessage(), e);
        }
        if (root == null || !root.isJsonObject()) {
            throw new ProtocolException("Frame is not a JSON object");
        }
        JsonObject obj = root.getAsJsonObject();
        requireType(obj);
        return obj;
    }

    /** Returns the message type. Valid only on objects that passed {@link #decodePayload}. */
    public static String type(JsonObject message) {
        return message.get("type").getAsString();
    }

    /** Returns a string field, or {@code null} if it is absent, null, or not a JSON string. */
    public static String optString(JsonObject message, String field) {
        JsonElement e = message.get(field);
        if (e == null || !e.isJsonPrimitive() || !e.getAsJsonPrimitive().isString()) {
            return null;
        }
        return e.getAsString();
    }

    private static void requireType(JsonObject obj) throws ProtocolException {
        JsonElement type = obj.get("type");
        if (type == null || !type.isJsonPrimitive() || !type.getAsJsonPrimitive().isString()) {
            throw new ProtocolException("Frame has no string \"type\" field");
        }
    }
}
