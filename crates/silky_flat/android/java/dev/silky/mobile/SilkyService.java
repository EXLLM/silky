package dev.silky.mobile;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;

/**
 * 前台服务：应用切到后台时，还在跑的长任务（本地 Agent 的命令、后台命令、下载 Linux 环境）不被系统杀掉。
 * 它自己什么都不做，只是挂着一条常驻通知让进程保持前台优先级；由 SilkyActivity.setKeepAlive 开关。
 * 没有通知权限时系统照样让它运行，只是通知栏里看不到
 */
public final class SilkyService extends Service {
    private static final String TAG = "silky";
    private static final String CHANNEL = "silky-work";
    private static final int NOTIFICATION_ID = 0x5157;
    static final String EXTRA_TITLE = "title";
    static final String EXTRA_TEXT = "text";

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String title = intent != null ? intent.getStringExtra(EXTRA_TITLE) : null;
        String text = intent != null ? intent.getStringExtra(EXTRA_TEXT) : null;
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager != null && manager.getNotificationChannel(CHANNEL) == null) {
            // 渠道名显示在系统的通知设置里；常驻通知不响铃、不弹出
            CharSequence name = title != null ? title : getApplicationInfo().loadLabel(getPackageManager());
            manager.createNotificationChannel(new NotificationChannel(CHANNEL, name, NotificationManager.IMPORTANCE_LOW));
        }
        Intent open = new Intent(this, SilkyActivity.class).setFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent tap = PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        int icon = getResources().getIdentifier("ic_notification", "drawable", getPackageName());
        Notification notification = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(icon != 0 ? icon : getApplicationInfo().icon)
                .setContentTitle(title != null ? title : getApplicationInfo().loadLabel(getPackageManager()))
                .setContentText(text)
                .setContentIntent(tap)
                .setOngoing(true)
                .build();
        try {
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            } else {
                startForeground(NOTIFICATION_ID, notification);
            }
        } catch (RuntimeException e) {
            // Android 12 起应用在后台时不许转成前台服务：这次就不保活了
            Log.w(TAG, "cannot start the foreground service: " + e.getClass().getSimpleName());
            stopSelf();
        }
        // 进程被杀以后不要系统再把它拉起来：任务已经跟着进程没了
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
