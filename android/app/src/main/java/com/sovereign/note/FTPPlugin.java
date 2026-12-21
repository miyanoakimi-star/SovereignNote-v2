package com.sovereign.note;

import android.util.Base64;

import com.getcapacitor.JSArray;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;

import org.apache.commons.net.ftp.FTP;
import org.apache.commons.net.ftp.FTPClient;
import org.apache.commons.net.ftp.FTPFile;
import org.apache.commons.net.ftp.FTPReply;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;

@CapacitorPlugin(name = "FTPPlugin")
public class FTPPlugin extends Plugin {

    private static final int CONNECT_TIMEOUT_MS = 10000;
    private static final int DEFAULT_TIMEOUT_MS = 15000;
    private static final int SO_TIMEOUT_MS = 15000;
    private static final int DATA_TIMEOUT_MS = 20000;
    private static final int BUFFER_SIZE = 8192;

    private static class FtpArgs {
        final String host;
        final int port;
        final String username;
        final String password;
        final String path;

        FtpArgs(String host, int port, String username, String password, String path) {
            this.host = host;
            this.port = port;
            this.username = username;
            this.password = password;
            this.path = path;
        }
    }

    /**
     * Extract all PluginCall parameters on the calling thread before spawning a worker thread.
     * Prevents race conditions and ART 5.1.1 crashes on devices such as Nokia N1.
     */
    private FtpArgs extractArgs(PluginCall call) {
        String rawHost = call.getString("host", "");
        String host = rawHost != null ? rawHost.trim() : "";
        Integer portObj = call.getInt("port", 21);
        int port = (portObj != null && portObj > 0 && portObj <= 65535) ? portObj : 21;

        // Strip optional ftp:// scheme if entered by user
        if (host.toLowerCase().startsWith("ftp://")) {
            host = host.substring(6);
        }
        int slashIdx = host.indexOf('/');
        if (slashIdx >= 0) {
            host = host.substring(0, slashIdx);
        }

        // Parse host:port syntax safely
        int colonIdx = host.lastIndexOf(':');
        if (colonIdx > 0 && colonIdx < host.length() - 1) {
            String portPart = host.substring(colonIdx + 1).trim();
            try {
                int parsedPort = Integer.parseInt(portPart);
                if (parsedPort > 0 && parsedPort <= 65535) {
                    port = parsedPort;
                    host = host.substring(0, colonIdx).trim();
                }
            } catch (NumberFormatException ignored) {}
        }

        String username = call.getString("username");
        if (username == null || username.trim().isEmpty()) {
            username = call.getString("user", "anonymous");
        }
        if (username == null || username.trim().isEmpty()) {
            username = "anonymous";
        } else {
            username = username.trim();
        }

        String password = call.getString("password");
        if (password == null) {
            password = call.getString("pass", "");
        }
        if (password == null) {
            password = "";
        }

        String path = call.getString("path", "");
        path = path != null ? path.trim() : "";

        return new FtpArgs(host, port, username, password, path);
    }

    private boolean isSafeFilename(String filename) {
        if (filename == null) return false;
        String trimmed = filename.trim();
        if (trimmed.isEmpty() || trimmed.length() > 180) return false;
        return !trimmed.contains("/") && !trimmed.contains("\\") && !trimmed.contains("..") && !trimmed.contains("\0");
    }

    private FTPClient connect(FtpArgs args) throws Exception {
        if (args.host.isEmpty()) {
            throw new IllegalArgumentException("FTP 服务器地址不能为空");
        }

        FTPClient ftp = new FTPClient();
        // Configure encoding & timeouts before connect for Android 5.1.1 stability
        ftp.setControlEncoding("UTF-8");
        ftp.setConnectTimeout(CONNECT_TIMEOUT_MS);
        ftp.setDefaultTimeout(DEFAULT_TIMEOUT_MS);
        ftp.setDataTimeout(DATA_TIMEOUT_MS);
        ftp.setBufferSize(BUFFER_SIZE);

        ftp.connect(args.host, args.port);
        ftp.setSoTimeout(SO_TIMEOUT_MS);

        int replyCode = ftp.getReplyCode();
        if (!FTPReply.isPositiveCompletion(replyCode)) {
            safeDisconnect(ftp);
            throw new Exception("FTP 服务器拒绝连接 (reply=" + replyCode + ")");
        }

        boolean loginOk = ftp.login(args.username, args.password);
        if (!loginOk) {
            safeDisconnect(ftp);
            throw new Exception("FTP 登录验证失败，请检查用户名或密码是否正确");
        }

        ftp.enterLocalPassiveMode();
        ftp.setFileType(FTP.BINARY_FILE_TYPE);
        return ftp;
    }

    private void safeDisconnect(FTPClient ftp) {
        if (ftp == null) return;
        try {
            if (ftp.isConnected()) {
                try { ftp.logout(); } catch (Throwable ignored) {}
                try { ftp.disconnect(); } catch (Throwable ignored) {}
            }
        } catch (Throwable ignored) {}
    }

    private void changeToTargetDirectory(FTPClient ftp, String path) throws Exception {
        if (path == null || path.trim().isEmpty()) {
            return;
        }
        String normalized = path.trim();
        if (ftp.changeWorkingDirectory(normalized)) {
            return;
        }
        if (ftp.makeDirectory(normalized) && ftp.changeWorkingDirectory(normalized)) {
            return;
        }

        String[] dirs = normalized.split("/");
        for (String dir : dirs) {
            if (dir == null || dir.isEmpty()) continue;
            if (!ftp.changeWorkingDirectory(dir)) {
                ftp.makeDirectory(dir);
                if (!ftp.changeWorkingDirectory(dir)) {
                    throw new Exception("无法创建或切换到目标 FTP 目录: " + normalized);
                }
            }
        }
    }

    private void safeReject(PluginCall call, String prefix, Throwable t) {
        if (t instanceof OutOfMemoryError) {
            call.reject(prefix + ": 设备内存不足，请尝试清理缓存或改用较小的备份文件");
            return;
        }
        String msg = t.getMessage();
        if (msg == null || msg.trim().isEmpty()) {
            msg = t.getClass().getSimpleName();
        }
        call.reject(prefix + ": " + msg);
    }

    private String safeReplyString(FTPClient ftp) {
        if (ftp == null) return "";
        try {
            String reply = ftp.getReplyString();
            return reply != null ? reply.trim() : "";
        } catch (Throwable ignored) {
            return "";
        }
    }

    @PluginMethod
    public void testConnection(PluginCall call) {
        final FtpArgs args = extractArgs(call);
        new Thread(() -> {
            FTPClient ftp = null;
            try {
                ftp = connect(args);
                if (!args.path.isEmpty()) {
                    changeToTargetDirectory(ftp, args.path);
                }

                JSObject ret = new JSObject();
                ret.put("success", true);
                ret.put("message", "FTP 连接且目录访问成功！");
                call.resolve(ret);
            } catch (Throwable t) {
                safeReject(call, "FTP 连接异常", t);
            } finally {
                safeDisconnect(ftp);
            }
        }).start();
    }

    @PluginMethod
    public void listFiles(PluginCall call) {
        final FtpArgs args = extractArgs(call);
        new Thread(() -> {
            FTPClient ftp = null;
            try {
                ftp = connect(args);
                if (!args.path.isEmpty()) {
                    changeToTargetDirectory(ftp, args.path);
                }

                FTPFile[] files = ftp.listFiles();
                JSArray fileList = new JSArray();
                if (files != null) {
                    for (FTPFile file : files) {
                        if (file == null) continue;
                        String name = file.getName();
                        if (name == null || ".".equals(name) || "..".equals(name)) continue;
                        JSObject f = new JSObject();
                        f.put("name", name);
                        f.put("size", file.getSize());
                        f.put("isDirectory", file.isDirectory());
                        fileList.put(f);
                    }
                }

                JSObject ret = new JSObject();
                ret.put("success", true);
                ret.put("files", fileList);
                call.resolve(ret);
            } catch (Throwable t) {
                safeReject(call, "FTP 获取文件列表失败", t);
            } finally {
                safeDisconnect(ftp);
            }
        }).start();
    }

    @PluginMethod
    public void downloadFile(PluginCall call) {
        final FtpArgs args = extractArgs(call);
        final String filename = call.getString("filename");
        final String encoding = call.getString("encoding", "utf8");

        if (!isSafeFilename(filename)) {
            call.reject("文件名无效或包含非法路径字符");
            return;
        }
        final String safeName = filename.trim();

        new Thread(() -> {
            FTPClient ftp = null;
            ByteArrayOutputStream out = null;
            try {
                ftp = connect(args);
                if (!args.path.isEmpty()) {
                    changeToTargetDirectory(ftp, args.path);
                }

                out = new ByteArrayOutputStream(BUFFER_SIZE);
                boolean success = ftp.retrieveFile(safeName, out);
                if (!success) {
                    String reply = safeReplyString(ftp);
                    String detail = reply.isEmpty() ? "" : " (" + reply + ")";
                    call.reject("下载文件失败或远端不存在: " + safeName + detail);
                    return;
                }

                byte[] bytes = out.toByteArray();
                String content = "base64".equalsIgnoreCase(encoding)
                        ? Base64.encodeToString(bytes, Base64.NO_WRAP)
                        : new String(bytes, StandardCharsets.UTF_8);

                JSObject ret = new JSObject();
                ret.put("success", true);
                ret.put("content", content);
                call.resolve(ret);
            } catch (Throwable t) {
                safeReject(call, "FTP 下载文件异常", t);
            } finally {
                if (out != null) {
                    try { out.close(); } catch (Throwable ignored) {}
                }
                safeDisconnect(ftp);
            }
        }).start();
    }

    @PluginMethod
    public void uploadFile(PluginCall call) {
        final FtpArgs args = extractArgs(call);
        final String filename = call.getString("filename");
        final String rawContent = call.getString("content", "");
        final String encoding = call.getString("encoding", "utf8");

        if (!isSafeFilename(filename)) {
            call.reject("文件名无效或包含非法路径字符");
            return;
        }
        final String safeName = filename.trim();
        final String safeContent = rawContent != null ? rawContent : "";
        final File cacheDir = getContext() != null ? getContext().getCacheDir() : null;

        new Thread(() -> {
            FTPClient ftp = null;
            File tempFile = null;
            BufferedInputStream in = null;
            try {
                byte[] payloadBytes;
                if ("base64".equalsIgnoreCase(encoding)) {
                    payloadBytes = Base64.decode(safeContent.trim(), Base64.DEFAULT);
                } else {
                    payloadBytes = safeContent.getBytes(StandardCharsets.UTF_8);
                }

                // Buffer to a temp file so FTPClient streams in small 8KB chunks (avoids OOM on Nokia N1)
                if (cacheDir != null && cacheDir.exists()) {
                    tempFile = File.createTempFile("sn_ftp_up_", ".tmp", cacheDir);
                    try (BufferedOutputStream bos = new BufferedOutputStream(new FileOutputStream(tempFile), BUFFER_SIZE)) {
                        bos.write(payloadBytes);
                        bos.flush();
                    }
                    // Allow GC to reclaim the decoded byte array before opening socket buffers
                    payloadBytes = null;
                }

                ftp = connect(args);
                if (!args.path.isEmpty()) {
                    changeToTargetDirectory(ftp, args.path);
                }

                boolean success;
                if (tempFile != null) {
                    in = new BufferedInputStream(new FileInputStream(tempFile), BUFFER_SIZE);
                    success = ftp.storeFile(safeName, in);
                } else {
                    success = ftp.storeFile(safeName, new java.io.ByteArrayInputStream(payloadBytes != null ? payloadBytes : new byte[0]));
                }

                if (success) {
                    JSObject ret = new JSObject();
                    ret.put("success", true);
                    ret.put("message", "文件上传成功");
                    call.resolve(ret);
                } else {
                    String reply = safeReplyString(ftp);
                    call.reject(reply.isEmpty() ? "上传文件到 FTP 服务器失败" : "上传文件到 FTP 服务器失败: " + reply);
                }
            } catch (Throwable t) {
                safeReject(call, "FTP 上传文件异常", t);
            } finally {
                if (in != null) {
                    try { in.close(); } catch (Throwable ignored) {}
                }
                if (tempFile != null && tempFile.exists()) {
                    try { tempFile.delete(); } catch (Throwable ignored) {}
                }
                safeDisconnect(ftp);
            }
        }).start();
    }

    @PluginMethod
    public void deleteFile(PluginCall call) {
        final FtpArgs args = extractArgs(call);
        final String filename = call.getString("filename");
        if (!isSafeFilename(filename)) {
            call.reject("文件名无效或包含非法路径字符");
            return;
        }
        final String safeName = filename.trim();

        new Thread(() -> {
            FTPClient ftp = null;
            try {
                ftp = connect(args);
                if (!args.path.isEmpty()) {
                    changeToTargetDirectory(ftp, args.path);
                }

                boolean success = ftp.deleteFile(safeName);
                if (success) {
                    JSObject ret = new JSObject();
                    ret.put("success", true);
                    ret.put("message", "文件删除成功");
                    call.resolve(ret);
                } else {
                    call.reject("删除文件失败或文件不存在");
                }
            } catch (Throwable t) {
                safeReject(call, "FTP 删除文件异常", t);
            } finally {
                safeDisconnect(ftp);
            }
        }).start();
    }

    @PluginMethod
    public void renameFile(PluginCall call) {
        final FtpArgs args = extractArgs(call);
        final String from = call.getString("from");
        final String to = call.getString("to");
        if (!isSafeFilename(from) || !isSafeFilename(to)) {
            call.reject("源文件名或目标文件名无效");
            return;
        }
        final String safeFrom = from.trim();
        final String safeTo = to.trim();

        new Thread(() -> {
            FTPClient ftp = null;
            try {
                ftp = connect(args);
                if (!args.path.isEmpty()) {
                    changeToTargetDirectory(ftp, args.path);
                }

                boolean success = ftp.rename(safeFrom, safeTo);
                if (success) {
                    JSObject ret = new JSObject();
                    ret.put("success", true);
                    ret.put("message", "文件重命名成功");
                    call.resolve(ret);
                } else {
                    call.reject("重命名文件失败或原文件不存在");
                }
            } catch (Throwable t) {
                safeReject(call, "FTP 重命名文件异常", t);
            } finally {
                safeDisconnect(ftp);
            }
        }).start();
    }

    @PluginMethod
    public void disconnect(PluginCall call) {
        JSObject ret = new JSObject();
        ret.put("success", true);
        ret.put("message", "已断开连接");
        call.resolve(ret);
    }
}
