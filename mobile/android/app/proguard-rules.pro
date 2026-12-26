# JNA's Android ProGuard rules cover the desktop AWT references in its AAR.
-dontwarn java.awt.*
-keep class uniffi.locall_mobile.** { *; }
-keep class com.sun.jna.** { *; }
-keepclasseswithmembernames class * {
    native <methods>;
}
