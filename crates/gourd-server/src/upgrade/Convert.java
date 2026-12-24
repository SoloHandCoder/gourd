import com.google.gson.JsonElement;
import com.google.gson.JsonParser;
import com.mojang.serialization.Dynamic;
import com.mojang.serialization.JsonOps;
import java.io.BufferedReader;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.SharedConstants;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.server.Bootstrap;
import net.minecraft.util.datafix.DataFixTypes;
import net.minecraft.util.datafix.DataFixers;

/**
 * Upgrades what the official server leaves to the moment when it is needed. Each line of the input is one file: its type,
 * its path, and for chunks the dimension and the generator. An empty line is the end. It answers with the paths of the files that it could not do.
 *
 * Gourd carries this compiled. After a change: javac --release 25 -g:none -cp "server-26.4.1.jar:libraries..." Convert.java
 */
class Convert {
    public static void main(String[] args) throws Exception {
        var out = System.out;
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        for (String line; (line = in.readLine()) != null && !line.isEmpty(); ) {
            String[] job = line.split("\t");
            try {
                convert(DataFixTypes.valueOf(job[0]), Path.of(job[1]), job);
                out.println("done");
            } catch (Throwable e) {
                out.println("failed " + e);
            }
            out.flush();
        }
        out.println("end");
        out.flush();
        // Minecraft has threads that would go on
        Runtime.getRuntime().halt(0);
    }

    static void convert(DataFixTypes type, Path file, String[] job) throws Exception {
        int now = SharedConstants.getCurrentVersion().dataVersion().version();
        var fixer = DataFixers.getDataFixer();
        if (file.toString().endsWith(".json")) {
            JsonElement old = JsonParser.parseString(Files.readString(file));
            var version = old.getAsJsonObject().remove("DataVersion");
            var data = type.updateToCurrentVersion(fixer, new Dynamic<>(JsonOps.INSTANCE, old), version == null ? 1343 : version.getAsInt());
            var json = data.getValue().getAsJsonObject();
            json.addProperty("DataVersion", now);
            Files.writeString(file, json.toString());
            return;
        }
        boolean chunk = job.length > 2;
        CompoundTag tag;
        if (chunk) {
            try (var in = new DataInputStream(Files.newInputStream(file))) {
                tag = NbtIo.read(in, NbtAccounter.unlimitedHeap());
            }
            var context = new CompoundTag();
            context.putString("dimension", job[2]);
            context.putString("generator", job[3]);
            tag.put("__context", context);
        } else {
            tag = NbtIo.readCompressed(file, NbtAccounter.unlimitedHeap());
        }
        int version = tag.getIntOr("DataVersion", chunk || type == DataFixTypes.PLAYER ? -1 : 1343);
        tag = type.updateToCurrentVersion(fixer, tag, version);
        tag.remove("__context");
        tag.putInt("DataVersion", now);
        if (chunk) {
            try (var out = new DataOutputStream(Files.newOutputStream(file))) {
                NbtIo.write(tag, out);
            }
        } else {
            NbtIo.writeCompressed(tag, file);
        }
    }
}
