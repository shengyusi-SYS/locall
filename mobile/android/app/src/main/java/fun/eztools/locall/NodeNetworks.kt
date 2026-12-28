package `fun`.eztools.locall

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.net.Inet6Address
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import uniffi.locall_mobile.HostNetwork
import uniffi.locall_mobile.HostNetworkKind
import uniffi.locall_mobile.MobileHost

/** Keep physical links visible even when a VPN is the app's default network. */
internal class NodeNetworks(private val context: Context) : AutoCloseable {
    private val manager = context.getSystemService(ConnectivityManager::class.java)
    private val changes = Channel<Unit>(Channel.CONFLATED)
    private val links = mutableMapOf<Network, LinkProperties>()
    private val kinds = mutableMapOf<Network, HostNetworkKind>()
    @Volatile private var preferred = manager.activeNetwork
    @Volatile private var bestPhysical: Network? = null
    private var multicast: WifiManager.MulticastLock? = null

    private fun kind(caps: NetworkCapabilities?): HostNetworkKind? = when {
        caps == null || !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) ||
            !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED) ||
            !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_TRUSTED) -> null
        caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> HostNetworkKind.WIFI
        caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> HostNetworkKind.ETHERNET
        caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) &&
            caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) -> HostNetworkKind.CELLULAR
        else -> null
    }

    private val physical = object : ConnectivityManager.NetworkCallback() {
        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
            val next = kind(caps)
            synchronized(links) {
                val previous = if (next == null) kinds.remove(network) else kinds.put(network, next)
                if (previous != next) changes.trySend(Unit)
            }
        }

        override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
            synchronized(links) {
                if (links.put(network, properties) != properties) changes.trySend(Unit)
            }
        }

        override fun onLost(network: Network) {
            synchronized(links) {
                kinds.remove(network)
                links.remove(network)
            }
            changes.trySend(Unit)
        }
    }

    private val system = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            preferred = network
            changes.trySend(Unit)
        }

        override fun onLost(network: Network) {
            if (preferred == network) preferred = null
            changes.trySend(Unit)
        }

        override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
            if (synchronized(links) { network !in kinds }) changes.trySend(Unit)
        }
    }

    // When Android's default is a VPN, ask Android which physical link has
    // Internet access. Local-only Wi-Fi is still useful for LAN discovery.
    private val internet = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            bestPhysical = network
            changes.trySend(Unit)
        }

        override fun onLost(network: Network) {
            if (bestPhysical == network) bestPhysical = null
            changes.trySend(Unit)
        }
    }

    init {
        // Seed once before the first bind. All subsequent changes come from callbacks.
        @Suppress("DEPRECATION")
        for (network in manager.allNetworks) {
            val kind = kind(manager.getNetworkCapabilities(network)) ?: continue
            val properties = manager.getLinkProperties(network) ?: continue
            kinds[network] = kind
            links[network] = properties
        }
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .addTransportType(NetworkCapabilities.TRANSPORT_ETHERNET)
            .addTransportType(NetworkCapabilities.TRANSPORT_CELLULAR)
        manager.registerNetworkCallback(request.build(), physical)
        manager.registerDefaultNetworkCallback(system)
        if (Build.VERSION.SDK_INT >= 31) {
            manager.registerBestMatchingNetworkCallback(
                request.addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET).build(),
                internet, Handler(Looper.getMainLooper()),
            )
        }
    }

    private val observer = NodeHostRuntime.scope.launch {
        for (change in changes) {
            runCatching { NodeHostRuntime.networkChanged(this@NodeNetworks) }
                .onFailure { Log.w("Locall", "Could not refresh network interfaces", it) }
        }
    }

    fun applyTo(host: MobileHost) = synchronized(links) {
        val primary = preferred?.takeIf { it in kinds } ?: bestPhysical
        val gateways = mutableMapOf<String, List<String>>()
        val networks = links.mapNotNull { (network, link) ->
            val device = link.interfaceName ?: return@mapNotNull null
            gateways[device] = link.routes.mapNotNull { route ->
                if (route.isDefaultRoute) (route.gateway as? Inet6Address)?.hostAddress?.substringBefore('%') else null
            }
            HostNetwork(
                device = device,
                handle = network.networkHandle.toULong(),
                kind = kinds[network] ?: return@mapNotNull null,
                dns = link.dnsServers.mapNotNull { it.hostAddress?.substringBefore('%') },
                preferred = network == primary,
            )
        }
        host.setNetworks(networks, gateways)
    }

    fun discovery(active: Boolean) {
        val wifi = active && synchronized(links) { kinds.containsValue(HostNetworkKind.WIFI) }
        if (wifi && multicast == null) {
            val manager = context.getSystemService(WifiManager::class.java) ?: return
            try {
                multicast = manager.createMulticastLock("Locall:discovery").apply { acquire() }
            } catch (error: SecurityException) {
                Log.w("Locall", "Wi-Fi multicast unavailable", error)
            }
        } else if (!wifi) {
            multicast?.release()
            multicast = null
        }
    }

    override fun close() {
        observer.cancel()
        if (Build.VERSION.SDK_INT >= 31) manager.unregisterNetworkCallback(internet)
        manager.unregisterNetworkCallback(system)
        manager.unregisterNetworkCallback(physical)
        discovery(false)
    }
}
