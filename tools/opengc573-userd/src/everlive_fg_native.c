/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_fg_native.c — Native Vulkan Compute Frame Generation Layer
 *
 * Layer name: VK_LAYER_EVERLIVE_fg_native
 *
 * Intercepts vkQueuePresentKHR on the swapchain, computes a GPU optical flow
 * field between the previous and current captured frames, and synthesizes
 * (multiplier - 1) intermediate frames (2x, 3x, 4x) via bidirectional
 * warp + occlusion-aware blending — with zero external Windows DLLs.
 *
 * Uses fixed Khronos Vulkan 1.1 C-ABI definitions so building requires only
 * glslc (for SPIR-V compute shaders) and no external vulkan-headers package.
 */

#include <math.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>

#include "shaders/fg_luma_down.spv.h"
#include "shaders/fg_flow.spv.h"
#include "shaders/fg_flow_smooth.spv.h"
#include "shaders/fg_warp_blend.spv.h"
#include "shaders/fg_rgb_down.spv.h"
#include "shaders/fg_warp_rife.spv.h"
#include "shaders/fg_ui_mask.spv.h"
#include "everlive_fg_rife.h"

#define FG_PYR_LEVELS 3

#if defined(__GNUC__) || defined(__clang__)
#define FG_EXPORT __attribute__((visibility("default")))
#else
#define FG_EXPORT
#endif

/* ------------------------------------------------------------------ */
/* Minimal Vulkan 1.1 C-ABI definitions (LP64)                        */
/* ------------------------------------------------------------------ */

typedef int32_t VkResult;
typedef uint32_t VkFlags;
typedef uint32_t VkBool32;
typedef uint64_t VkDeviceSize;
typedef uint32_t VkStructureType;
typedef uint32_t VkLayerFunction;
typedef void (*PFN_vkVoidFunction)(void);

typedef uint64_t VkSurfaceKHR;
typedef uint64_t VkSwapchainKHR;
typedef uint64_t VkImage;
typedef uint64_t VkImageView;
typedef uint64_t VkBuffer;
typedef uint64_t VkDeviceMemory;
typedef uint64_t VkSampler;
typedef uint64_t VkShaderModule;
typedef uint64_t VkDescriptorSetLayout;
typedef uint64_t VkPipelineLayout;
typedef uint64_t VkPipeline;
typedef uint64_t VkPipelineCache;
typedef uint64_t VkDescriptorPool;
typedef uint64_t VkDescriptorSet;
typedef uint64_t VkCommandPool;
typedef uint64_t VkSemaphore;
typedef uint64_t VkFence;

#define VK_SUCCESS 0
#define VK_SUBOPTIMAL_KHR 1000001003
#define VK_ERROR_INITIALIZATION_FAILED (-3)

#define VK_STRUCTURE_TYPE_APPLICATION_INFO 0
#define VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO 1
#define VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO 3
#define VK_STRUCTURE_TYPE_SUBMIT_INFO 4
#define VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO 5
#define VK_STRUCTURE_TYPE_FENCE_CREATE_INFO 8
#define VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO 9
#define VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO 12
#define VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO 14
#define VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO 15
#define VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO 16
#define VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO 29
#define VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO 18
#define VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO 30
#define VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO 31
#define VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO 32
#define VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO 33
#define VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO 34
#define VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET 35
#define VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO 39
#define VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO 40
#define VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO 42
#define VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER 45
#define VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO 47
#define VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO 48
#define VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR 1000001000
#define VK_STRUCTURE_TYPE_PRESENT_INFO_KHR 1000001001

#define VK_LAYER_LINK_INFO 0
#define LAYER_NEGOTIATE_INTERFACE_STRUCT 1

#define VK_FORMAT_R8G8B8A8_UNORM 37
#define VK_FORMAT_R8_UNORM 9
#define VK_FORMAT_B8G8R8A8_UNORM 44
#define VK_FORMAT_B8G8R8A8_SRGB 50
#define VK_FORMAT_R8G8B8A8_SRGB 43
#define VK_FORMAT_R16F 76
#define VK_FORMAT_R16G16B16A16_SFLOAT 97

#define VK_IMAGE_TYPE_2D 1
#define VK_IMAGE_TILING_OPTIMAL 0
#define VK_IMAGE_USAGE_TRANSFER_SRC_BIT 0x00000001
#define VK_IMAGE_USAGE_TRANSFER_DST_BIT 0x00000002
#define VK_IMAGE_USAGE_SAMPLED_BIT 0x00000004
#define VK_IMAGE_USAGE_STORAGE_BIT 0x00000008
#define VK_IMAGE_VIEW_TYPE_2D 1
#define VK_IMAGE_ASPECT_COLOR_BIT 0x00000001
#define VK_SHARING_MODE_EXCLUSIVE 0
#define VK_SAMPLE_COUNT_1_BIT 1

#define VK_IMAGE_LAYOUT_UNDEFINED 0
#define VK_IMAGE_LAYOUT_GENERAL 1
#define VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL 5
#define VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL 6
#define VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL 7
#define VK_IMAGE_LAYOUT_PRESENT_SRC_KHR 1000001002

#define VK_ACCESS_SHADER_READ_BIT 0x00000020
#define VK_ACCESS_SHADER_WRITE_BIT 0x00000040
#define VK_ACCESS_TRANSFER_READ_BIT 0x00000800
#define VK_ACCESS_TRANSFER_WRITE_BIT 0x00001000
#define VK_ACCESS_MEMORY_READ_BIT 0x00008000

#define VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT 0x00000001
#define VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT 0x00000800
#define VK_PIPELINE_STAGE_TRANSFER_BIT 0x00001000
#define VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT 0x00002000
#define VK_PIPELINE_STAGE_ALL_COMMANDS_BIT 0x00010000

#define VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT 0x00000001
#define VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT 0x00000002
#define VK_MEMORY_PROPERTY_HOST_COHERENT_BIT 0x00000004
#define VK_MEMORY_PROPERTY_HOST_CACHED_BIT 0x00000008
#define VK_BUFFER_USAGE_TRANSFER_SRC_BIT 0x00000001
#define VK_BUFFER_USAGE_STORAGE_BUFFER_BIT 0x00000020
#define VK_DESCRIPTOR_TYPE_STORAGE_BUFFER 7
#define VK_WHOLE_SIZE (~0ULL)
#define VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT 0x00000002
#define VK_COMMAND_BUFFER_LEVEL_PRIMARY 0
#define VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT 0x00000001
#define VK_PIPELINE_BIND_POINT_COMPUTE 1
#define VK_SHADER_STAGE_COMPUTE_BIT 0x00000020
#define VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER 1
#define VK_DESCRIPTOR_TYPE_STORAGE_IMAGE 3
#define VK_FILTER_LINEAR 1
#define VK_SAMPLER_MIPMAP_MODE_NEAREST 0
#define VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE 2
#define VK_QUEUE_FAMILY_IGNORED (~0U)
#define VK_FENCE_CREATE_SIGNALED_BIT 0x00000001

typedef struct {
	uint32_t width;
	uint32_t height;
	uint32_t depth;
} VkExtent3D;

typedef struct {
	uint32_t width;
	uint32_t height;
} VkExtent2D;

typedef struct {
	int32_t x;
	int32_t y;
	int32_t z;
} VkOffset3D;

typedef struct {
	VkFlags aspectMask;
	uint32_t baseMipLevel;
	uint32_t levelCount;
	uint32_t baseArrayLayer;
	uint32_t layerCount;
} VkImageSubresourceRange;

typedef struct {
	VkFlags aspectMask;
	uint32_t mipLevel;
	uint32_t baseArrayLayer;
	uint32_t layerCount;
} VkImageSubresourceLayers;

typedef struct {
	VkImageSubresourceLayers srcSubresource;
	VkOffset3D srcOffset;
	VkImageSubresourceLayers dstSubresource;
	VkOffset3D dstOffset;
	VkExtent3D extent;
} VkImageCopy;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags srcAccessMask;
	VkFlags dstAccessMask;
	uint32_t oldLayout;
	uint32_t newLayout;
	uint32_t srcQueueFamilyIndex;
	uint32_t dstQueueFamilyIndex;
	VkImage image;
	VkImageSubresourceRange subresourceRange;
} VkImageMemoryBarrier;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t imageType;
	uint32_t format;
	VkExtent3D extent;
	uint32_t mipLevels;
	uint32_t arrayLayers;
	uint32_t samples;
	uint32_t tiling;
	VkFlags usage;
	uint32_t sharingMode;
	uint32_t queueFamilyIndexCount;
	const uint32_t *pQueueFamilyIndices;
	uint32_t initialLayout;
} VkImageCreateInfo;

typedef struct {
	uint32_t r, g, b, a;
} VkComponentMapping;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	VkImage image;
	uint32_t viewType;
	uint32_t format;
	VkComponentMapping components;
	VkImageSubresourceRange subresourceRange;
} VkImageViewCreateInfo;

typedef struct {
	VkDeviceSize size;
	VkDeviceSize alignment;
	uint32_t memoryTypeBits;
} VkMemoryRequirements;

typedef struct {
	VkFlags propertyFlags;
	uint32_t heapIndex;
} VkMemoryType;

typedef struct {
	VkDeviceSize size;
	VkFlags flags;
} VkMemoryHeap;

typedef struct {
	uint32_t memoryTypeCount;
	VkMemoryType memoryTypes[32];
	uint32_t memoryHeapCount;
	VkMemoryHeap memoryHeaps[16];
} VkPhysicalDeviceMemoryProperties;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkDeviceSize allocationSize;
	uint32_t memoryTypeIndex;
} VkMemoryAllocateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t magFilter;
	uint32_t minFilter;
	uint32_t mipmapMode;
	uint32_t addressModeU;
	uint32_t addressModeV;
	uint32_t addressModeW;
	float mipLodBias;
	VkBool32 anisotropyEnable;
	float maxAnisotropy;
	VkBool32 compareEnable;
	uint32_t compareOp;
	float minLod;
	float maxLod;
	uint32_t borderColor;
	VkBool32 unnormalizedCoordinates;
} VkSamplerCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	size_t codeSize;
	const uint32_t *pCode;
} VkShaderModuleCreateInfo;

typedef struct {
	uint32_t binding;
	uint32_t descriptorType;
	uint32_t descriptorCount;
	VkFlags stageFlags;
	const VkSampler *pImmutableSamplers;
} VkDescriptorSetLayoutBinding;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t bindingCount;
	const VkDescriptorSetLayoutBinding *pBindings;
} VkDescriptorSetLayoutCreateInfo;

typedef struct {
	VkFlags stageFlags;
	uint32_t offset;
	uint32_t size;
} VkPushConstantRange;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t setLayoutCount;
	const VkDescriptorSetLayout *pSetLayouts;
	uint32_t pushConstantRangeCount;
	const VkPushConstantRange *pPushConstantRanges;
} VkPipelineLayoutCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t stage;
	VkShaderModule module;
	const char *pName;
	const void *pSpecializationInfo;
} VkPipelineShaderStageCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	VkPipelineShaderStageCreateInfo stage;
	VkPipelineLayout layout;
	VkPipeline basePipelineHandle;
	int32_t basePipelineIndex;
} VkComputePipelineCreateInfo;

typedef struct {
	uint32_t type;
	uint32_t descriptorCount;
} VkDescriptorPoolSize;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t maxSets;
	uint32_t poolSizeCount;
	const VkDescriptorPoolSize *pPoolSizes;
} VkDescriptorPoolCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkDescriptorPool descriptorPool;
	uint32_t descriptorSetCount;
	const VkDescriptorSetLayout *pSetLayouts;
} VkDescriptorSetAllocateInfo;

typedef struct {
	VkSampler sampler;
	VkImageView imageView;
	uint32_t imageLayout;
} VkDescriptorImageInfo;

typedef struct {
	VkBuffer buffer;
	VkDeviceSize offset;
	VkDeviceSize range;
} VkDescriptorBufferInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	VkDeviceSize size;
	VkFlags usage;
	uint32_t sharingMode;
	uint32_t queueFamilyIndexCount;
	const uint32_t *pQueueFamilyIndices;
} VkBufferCreateInfo;

typedef struct {
	VkDeviceSize bufferOffset;
	uint32_t bufferRowLength;
	uint32_t bufferImageHeight;
	VkImageSubresourceLayers imageSubresource;
	VkOffset3D imageOffset;
	VkExtent3D imageExtent;
} VkBufferImageCopy;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkDescriptorSet dstSet;
	uint32_t dstBinding;
	uint32_t dstArrayElement;
	uint32_t descriptorCount;
	uint32_t descriptorType;
	const VkDescriptorImageInfo *pImageInfo;
	const void *pBufferInfo;
	const void *pTexelBufferView;
} VkWriteDescriptorSet;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t queueFamilyIndex;
} VkCommandPoolCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkCommandPool commandPool;
	uint32_t level;
	uint32_t commandBufferCount;
} VkCommandBufferAllocateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	const void *pInheritanceInfo;
} VkCommandBufferBeginInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
} VkSemaphoreCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
} VkFenceCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	uint32_t waitSemaphoreCount;
	const VkSemaphore *pWaitSemaphores;
	const VkFlags *pWaitDstStageMask;
	uint32_t commandBufferCount;
	const void *pCommandBuffers;
	uint32_t signalSemaphoreCount;
	const VkSemaphore *pSignalSemaphores;
} VkSubmitInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	VkSurfaceKHR surface;
	uint32_t minImageCount;
	uint32_t imageFormat;
	uint32_t imageColorSpace;
	VkExtent2D imageExtent;
	uint32_t imageArrayLayers;
	VkFlags imageUsage;
	uint32_t imageSharingMode;
	uint32_t queueFamilyIndexCount;
	const uint32_t *pQueueFamilyIndices;
	uint32_t preTransform;
	uint32_t compositeAlpha;
	uint32_t presentMode;
	VkBool32 clipped;
	VkSwapchainKHR oldSwapchain;
} VkSwapchainCreateInfoKHR;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	uint32_t waitSemaphoreCount;
	const VkSemaphore *pWaitSemaphores;
	uint32_t swapchainCount;
	const VkSwapchainKHR *pSwapchains;
	const uint32_t *pImageIndices;
	VkResult *pResults;
} VkPresentInfoKHR;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	uint32_t queueFlags;
	uint32_t queueCount;
	uint32_t timestampValidBits;
	VkExtent3D minImageTransferGranularity;
} VkQueueFamilyProperties;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t queueFamilyIndex;
	uint32_t queueCount;
	const float *pQueuePriorities;
} VkDeviceQueueCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkFlags flags;
	uint32_t queueCreateInfoCount;
	const VkDeviceQueueCreateInfo *pQueueCreateInfos;
} VkDeviceCreateInfo;

typedef struct {
	VkStructureType sType;
	const void *pNext;
} VkBaseStruct;

typedef PFN_vkVoidFunction (*PFN_vkGetInstanceProcAddr)(void *instance, const char *pName);
typedef PFN_vkVoidFunction (*PFN_vkGetDeviceProcAddr)(void *device, const char *pName);
typedef PFN_vkVoidFunction (*PFN_GetPhysicalDeviceProcAddr)(void *instance, const char *pName);

typedef struct {
	VkStructureType sType;
	void *pNext;
	uint32_t loaderLayerInterfaceVersion;
	PFN_vkGetInstanceProcAddr pfnGetInstanceProcAddr;
	PFN_vkGetDeviceProcAddr pfnGetDeviceProcAddr;
	PFN_GetPhysicalDeviceProcAddr pfnGetPhysicalDeviceProcAddr;
} VkNegotiateLayerInterface;

typedef struct VkLayerInstanceLink_ {
	struct VkLayerInstanceLink_ *pNext;
	PFN_vkGetInstanceProcAddr pfnNextGetInstanceProcAddr;
	PFN_GetPhysicalDeviceProcAddr pfnNextGetPhysicalDeviceProcAddr;
} VkLayerInstanceLink;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkLayerFunction function;
	union {
		VkLayerInstanceLink *pLayerInfo;
		void *pfnSetInstanceLoaderData;
	} u;
} VkLayerInstanceCreateInfo;

typedef struct VkLayerDeviceLink_ {
	struct VkLayerDeviceLink_ *pNext;
	PFN_vkGetInstanceProcAddr pfnNextGetInstanceProcAddr;
	PFN_vkGetDeviceProcAddr pfnNextGetDeviceProcAddr;
} VkLayerDeviceLink;

typedef struct {
	VkStructureType sType;
	const void *pNext;
	VkLayerFunction function;
	union {
		VkLayerDeviceLink *pLayerInfo;
		void *pfnSetDeviceLoaderData;
	} u;
} VkLayerDeviceCreateInfo;

typedef VkResult (*PFN_vkCreateInstance)(const void *, const void *, void **);
typedef void (*PFN_vkDestroyInstance)(void *, const void *);
typedef VkResult (*PFN_vkCreateDevice)(void *, const VkDeviceCreateInfo *, const void *, void **);
typedef void (*PFN_vkDestroyDevice)(void *, const void *);
typedef void (*PFN_vkGetPhysicalDeviceMemoryProperties)(void *, VkPhysicalDeviceMemoryProperties *);
typedef VkResult (*PFN_vkCreateSwapchainKHR)(void *, const VkSwapchainCreateInfoKHR *, const void *, VkSwapchainKHR *);
typedef void (*PFN_vkDestroySwapchainKHR)(void *, VkSwapchainKHR, const void *);
typedef VkResult (*PFN_vkGetSwapchainImagesKHR)(void *, VkSwapchainKHR, uint32_t *, VkImage *);
typedef VkResult (*PFN_vkAcquireNextImageKHR)(void *, VkSwapchainKHR, uint64_t, VkSemaphore, VkFence, uint32_t *);
typedef VkResult (*PFN_vkQueuePresentKHR)(void *, const VkPresentInfoKHR *);
typedef VkResult (*PFN_vkQueueSubmit)(void *, uint32_t, const VkSubmitInfo *, VkFence);
typedef VkResult (*PFN_vkQueueWaitIdle)(void *);
typedef VkResult (*PFN_vkDeviceWaitIdle)(void *);
typedef VkResult (*PFN_vkCreateCommandPool)(void *, const VkCommandPoolCreateInfo *, const void *, VkCommandPool *);
typedef void (*PFN_vkDestroyCommandPool)(void *, VkCommandPool, const void *);
typedef VkResult (*PFN_vkAllocateCommandBuffers)(void *, const VkCommandBufferAllocateInfo *, void **);
typedef VkResult (*PFN_vkBeginCommandBuffer)(void *, const VkCommandBufferBeginInfo *);
typedef VkResult (*PFN_vkEndCommandBuffer)(void *);
typedef VkResult (*PFN_vkResetCommandBuffer)(void *, VkFlags);
typedef VkResult (*PFN_vkCreateSemaphore)(void *, const VkSemaphoreCreateInfo *, const void *, VkSemaphore *);
typedef void (*PFN_vkDestroySemaphore)(void *, VkSemaphore, const void *);
typedef VkResult (*PFN_vkCreateFence)(void *, const VkFenceCreateInfo *, const void *, VkFence *);
typedef void (*PFN_vkDestroyFence)(void *, VkFence, const void *);
typedef VkResult (*PFN_vkWaitForFences)(void *, uint32_t, const VkFence *, VkBool32, uint64_t);
typedef VkResult (*PFN_vkResetFences)(void *, uint32_t, const VkFence *);
typedef VkResult (*PFN_vkCreateImage)(void *, const VkImageCreateInfo *, const void *, VkImage *);
typedef void (*PFN_vkDestroyImage)(void *, VkImage, const void *);
typedef void (*PFN_vkGetImageMemoryRequirements)(void *, VkImage, VkMemoryRequirements *);
typedef VkResult (*PFN_vkCreateBuffer)(void *, const VkBufferCreateInfo *, const void *, VkBuffer *);
typedef void (*PFN_vkDestroyBuffer)(void *, VkBuffer, const void *);
typedef void (*PFN_vkGetBufferMemoryRequirements)(void *, VkBuffer, VkMemoryRequirements *);
typedef VkResult (*PFN_vkAllocateMemory)(void *, const VkMemoryAllocateInfo *, const void *, VkDeviceMemory *);
typedef void (*PFN_vkFreeMemory)(void *, VkDeviceMemory, const void *);
typedef VkResult (*PFN_vkMapMemory)(void *, VkDeviceMemory, VkDeviceSize, VkDeviceSize, VkFlags, void **);
typedef void (*PFN_vkUnmapMemory)(void *, VkDeviceMemory);
typedef VkResult (*PFN_vkBindImageMemory)(void *, VkImage, VkDeviceMemory, VkDeviceSize);
typedef VkResult (*PFN_vkBindBufferMemory)(void *, VkBuffer, VkDeviceMemory, VkDeviceSize);
typedef VkResult (*PFN_vkCreateImageView)(void *, const VkImageViewCreateInfo *, const void *, VkImageView *);
typedef void (*PFN_vkDestroyImageView)(void *, VkImageView, const void *);
typedef VkResult (*PFN_vkCreateSampler)(void *, const VkSamplerCreateInfo *, const void *, VkSampler *);
typedef void (*PFN_vkDestroySampler)(void *, VkSampler, const void *);
typedef VkResult (*PFN_vkCreateShaderModule)(void *, const VkShaderModuleCreateInfo *, const void *, VkShaderModule *);
typedef void (*PFN_vkDestroyShaderModule)(void *, VkShaderModule, const void *);
typedef VkResult (*PFN_vkCreateDescriptorSetLayout)(void *, const VkDescriptorSetLayoutCreateInfo *, const void *, VkDescriptorSetLayout *);
typedef void (*PFN_vkDestroyDescriptorSetLayout)(void *, VkDescriptorSetLayout, const void *);
typedef VkResult (*PFN_vkCreatePipelineLayout)(void *, const VkPipelineLayoutCreateInfo *, const void *, VkPipelineLayout *);
typedef void (*PFN_vkDestroyPipelineLayout)(void *, VkPipelineLayout, const void *);
typedef VkResult (*PFN_vkCreateComputePipelines)(void *, VkPipelineCache, uint32_t, const VkComputePipelineCreateInfo *, const void *, VkPipeline *);
typedef void (*PFN_vkDestroyPipeline)(void *, VkPipeline, const void *);
typedef VkResult (*PFN_vkCreateDescriptorPool)(void *, const VkDescriptorPoolCreateInfo *, const void *, VkDescriptorPool *);
typedef void (*PFN_vkDestroyDescriptorPool)(void *, VkDescriptorPool, const void *);
typedef VkResult (*PFN_vkAllocateDescriptorSets)(void *, const VkDescriptorSetAllocateInfo *, VkDescriptorSet *);
typedef void (*PFN_vkUpdateDescriptorSets)(void *, uint32_t, const VkWriteDescriptorSet *, uint32_t, const void *);
typedef void (*PFN_vkCmdPipelineBarrier)(void *, VkFlags, VkFlags, VkFlags, uint32_t, const void *, uint32_t, const void *, uint32_t, const VkImageMemoryBarrier *);
typedef void (*PFN_vkCmdCopyImage)(void *, VkImage, uint32_t, VkImage, uint32_t, uint32_t, const VkImageCopy *);
typedef void (*PFN_vkCmdCopyBufferToImage)(void *, VkBuffer, VkImage, uint32_t, uint32_t, const VkBufferImageCopy *);
typedef void (*PFN_vkCmdBindPipeline)(void *, uint32_t, VkPipeline);
typedef void (*PFN_vkCmdBindDescriptorSets)(void *, uint32_t, VkPipelineLayout, uint32_t, uint32_t, const VkDescriptorSet *, uint32_t, const uint32_t *);
typedef void (*PFN_vkCmdPushConstants)(void *, VkPipelineLayout, VkFlags, uint32_t, uint32_t, const void *);
typedef void (*PFN_vkCmdDispatch)(void *, uint32_t, uint32_t, uint32_t);

/* ------------------------------------------------------------------ */
/* Layer runtime state                                                 */
/* ------------------------------------------------------------------ */

#define FG_MAX_ENTRIES 16
#define FG_MAX_SW_IMAGES 16
#define FG_MAX_MULT 4

static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static int g_cfg_mult = 2;
static float g_cfg_flow_scale = 0.65f;
static int g_cfg_perf = 0;
static int g_cfg_hud_preset = 0;   /* 0=off, 1=crosshair, 2=subtitles, 3=corners, 4=crosshair+corners */
static int g_cfg_bypass = 0;       /* 1 = hold-to-compare raw original */
static int g_cfg_freeze = 0;       /* 1 = freeze current frame */
static double g_cfg_source_hz = 0.0;

static bool native_layer_disabled(void)
{
	const char *dis = getenv("DISABLE_EVERLIVE_FG_NATIVE");
	if (dis && *dis && strcmp(dis, "0") != 0)
		return true;
	const char *en = getenv("EVERLIVE_FG_NATIVE");
	return !en || strcmp(en, "1") != 0;
}

struct fg_warp_push {
	uint32_t outW;
	uint32_t outH;
	float alpha;
	uint32_t isBgra;
	uint32_t flags;
	uint32_t rifeW;
	uint32_t rifeH;
	uint32_t pad2;
	float boxes[4][4];
};

static double fg_now_ms(void)
{
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec * 1e-6;
}

static void poll_live_ext_config(void)
{
	static double s_last_check_ms;
	static time_t s_last_mtime;
	double now = fg_now_ms();
	if (now - s_last_check_ms < 250.0)
		return;
	s_last_check_ms = now;

	const char *home = getenv("HOME");
	if (!home || !*home)
		return;
	char path[512];
	snprintf(path, sizeof(path), "%s/.config/everlive/native_fg_live.cfg", home);
	struct stat st;
	if (stat(path, &st) != 0 || st.st_mtime == s_last_mtime)
		return;
	s_last_mtime = st.st_mtime;

	FILE *f = fopen(path, "r");
	if (!f)
		return;
	int hud = -1;
	char line[128];
	while (fgets(line, sizeof(line), f)) {
		int iv;
		if (sscanf(line, "hud=%d", &iv) == 1)
			hud = iv;
	}
	fclose(f);
	pthread_mutex_lock(&g_lock);
	if (hud >= 0 && hud <= 4)
		g_cfg_hud_preset = hud;
	pthread_mutex_unlock(&g_lock);
}

static void build_warp_push(struct fg_warp_push *pc, uint32_t w, uint32_t h,
			    float alpha, bool is_bgra, int hud_preset,
			    uint32_t rife_w, uint32_t rife_h)
{
	memset(pc, 0, sizeof(*pc));
	pc->outW = w;
	pc->outH = h;
	pc->alpha = alpha;
	pc->isBgra = is_bgra ? 1U : 0U;
	pc->rifeW = rife_w;
	pc->rifeH = rife_h;
	if (hud_preset == 1 || hud_preset == 4)
		pc->flags |= 1U; /* crosshair guard */
	if (hud_preset == 2) {
		pc->flags |= 2U;
		/* Bottom subtitle band */
		pc->boxes[0][0] = 0.12f; pc->boxes[0][1] = 0.78f;
		pc->boxes[0][2] = 0.88f; pc->boxes[0][3] = 0.96f;
	} else if (hud_preset == 3 || hud_preset == 4) {
		pc->flags |= 2U;
		/* 4 corner HUD zones (minimap, health, ammo, status) */
		pc->boxes[0][0] = 0.01f; pc->boxes[0][1] = 0.01f; pc->boxes[0][2] = 0.24f; pc->boxes[0][3] = 0.24f;
		pc->boxes[1][0] = 0.76f; pc->boxes[1][1] = 0.01f; pc->boxes[1][2] = 0.99f; pc->boxes[1][3] = 0.24f;
		pc->boxes[2][0] = 0.01f; pc->boxes[2][1] = 0.76f; pc->boxes[2][2] = 0.26f; pc->boxes[2][3] = 0.99f;
		pc->boxes[3][0] = 0.74f; pc->boxes[3][1] = 0.76f; pc->boxes[3][2] = 0.99f; pc->boxes[3][3] = 0.99f;
	}
}

struct fg_tex {
	VkImage img;
	VkDeviceMemory mem;
	VkImageView view;
	uint32_t layout;
};

struct fg_buf {
	VkBuffer buf;
	VkDeviceMemory mem;
	void *ptr;
	VkDeviceSize size;
};

struct fg_inst {
	void *key;
	void *instance;
	PFN_vkGetInstanceProcAddr next_gipa;
	PFN_vkDestroyInstance next_destroy;
	PFN_vkGetPhysicalDeviceMemoryProperties get_mem_props;
};

struct fg_dev {
	void *key;
	void *device;
	void *phys_dev;
	struct fg_inst *inst;
	uint32_t queue_family;

	PFN_vkGetDeviceProcAddr next_gdpa;
	PFN_vkDestroyDevice next_destroy;
	PFN_vkCreateSwapchainKHR next_create_swapchain;
	PFN_vkDestroySwapchainKHR next_destroy_swapchain;
	PFN_vkGetSwapchainImagesKHR next_get_swapchain_images;
	PFN_vkAcquireNextImageKHR next_acquire_next_image;
	PFN_vkQueuePresentKHR next_queue_present;
	PFN_vkQueueSubmit queue_submit;
	PFN_vkDeviceWaitIdle device_wait_idle;

	PFN_vkCreateCommandPool create_cmd_pool;
	PFN_vkDestroyCommandPool destroy_cmd_pool;
	PFN_vkAllocateCommandBuffers alloc_cmd_bufs;
	PFN_vkBeginCommandBuffer begin_cmd;
	PFN_vkEndCommandBuffer end_cmd;
	PFN_vkResetCommandBuffer reset_cmd;
	PFN_vkCreateSemaphore create_sem;
	PFN_vkDestroySemaphore destroy_sem;
	PFN_vkCreateFence create_fence;
	PFN_vkDestroyFence destroy_fence;
	PFN_vkWaitForFences wait_fences;
	PFN_vkResetFences reset_fences;
	PFN_vkCreateImage create_image;
	PFN_vkDestroyImage destroy_image;
	PFN_vkGetImageMemoryRequirements get_img_mem_req;
	PFN_vkCreateBuffer create_buffer;
	PFN_vkDestroyBuffer destroy_buffer;
	PFN_vkGetBufferMemoryRequirements get_buf_mem_req;
	PFN_vkAllocateMemory alloc_mem;
	PFN_vkFreeMemory free_mem;
	PFN_vkMapMemory map_mem;
	PFN_vkUnmapMemory unmap_mem;
	PFN_vkBindImageMemory bind_img_mem;
	PFN_vkBindBufferMemory bind_buf_mem;
	PFN_vkCreateImageView create_img_view;
	PFN_vkDestroyImageView destroy_img_view;
	PFN_vkCreateSampler create_sampler;
	PFN_vkDestroySampler destroy_sampler;
	PFN_vkCreateShaderModule create_shader;
	PFN_vkDestroyShaderModule destroy_shader;
	PFN_vkCreateDescriptorSetLayout create_dsl;
	PFN_vkDestroyDescriptorSetLayout destroy_dsl;
	PFN_vkCreatePipelineLayout create_pl;
	PFN_vkDestroyPipelineLayout destroy_pl;
	PFN_vkCreateComputePipelines create_pipes;
	PFN_vkDestroyPipeline destroy_pipe;
	PFN_vkCreateDescriptorPool create_dp;
	PFN_vkDestroyDescriptorPool destroy_dp;
	PFN_vkAllocateDescriptorSets alloc_ds;
	PFN_vkUpdateDescriptorSets update_ds;
	PFN_vkCmdPipelineBarrier cmd_barrier;
	PFN_vkCmdCopyImage cmd_copy_image;
	PFN_vkCmdCopyBufferToImage cmd_copy_buf_to_img;
	PFN_vkCmdBindPipeline cmd_bind_pipe;
	PFN_vkCmdBindDescriptorSets cmd_bind_ds;
	PFN_vkCmdPushConstants cmd_push;
	PFN_vkCmdDispatch cmd_dispatch;

	/* Compute resources */
	bool pipes_ready;
	struct fg_rife_ctx *rife;
	struct fg_rife_ctx *rife_lite;
	VkSampler sampler;
	VkDescriptorSetLayout dsl_luma;
	VkDescriptorSetLayout dsl_flow;
	VkDescriptorSetLayout dsl_smooth;
	VkDescriptorSetLayout dsl_warp;
	VkDescriptorSetLayout dsl_rgb_down;
	VkDescriptorSetLayout dsl_warp_rife;
	VkDescriptorSetLayout dsl_ui_mask;
	VkPipelineLayout pl_luma;
	VkPipelineLayout pl_flow;
	VkPipelineLayout pl_smooth;
	VkPipelineLayout pl_warp;
	VkPipelineLayout pl_rgb_down;
	VkPipelineLayout pl_warp_rife;
	VkPipelineLayout pl_ui_mask;
	VkPipeline pipe_luma;
	VkPipeline pipe_flow;
	VkPipeline pipe_smooth;
	VkPipeline pipe_warp;
	VkPipeline pipe_rgb_down;
	VkPipeline pipe_warp_rife;
	VkPipeline pipe_ui_mask;
	VkDescriptorPool dp;
	VkDescriptorSet ds_luma[2][FG_PYR_LEVELS];
	VkDescriptorSet ds_flow[2][FG_PYR_LEVELS];
	VkDescriptorSet ds_smooth[2];
	VkDescriptorSet ds_warp[2];
	VkDescriptorSet ds_rgb_down[2];
	VkDescriptorSet ds_warp_rife[2];
	VkDescriptorSet ds_ui_mask[2];
	VkCommandPool cmd_pool;
	void *cmd_prep;
	void *cmd_gen[FG_MAX_MULT];
	VkSemaphore sem_prep;
	VkSemaphore sem_acq;
	VkSemaphore sem_gen[FG_MAX_MULT];
	VkFence fence_frame;
	VkFence fence_slot[2];

	/* Active swapchain state */
	VkSwapchainKHR swapchain;
	uint32_t sw_w;
	uint32_t sw_h;
	uint32_t sw_format;
	bool is_bgra;
	bool use_mailbox;
	uint32_t sw_img_count;
	VkImage sw_imgs[FG_MAX_SW_IMAGES];

	uint32_t flow_w;
	uint32_t flow_h;
	uint32_t rife_w;
	uint32_t rife_h;
	uint32_t ui_w;
	uint32_t ui_h;
	uint32_t ui_ready;
	uint32_t pyr_w[FG_PYR_LEVELS];
	uint32_t pyr_h[FG_PYR_LEVELS];
	struct fg_tex frames[2];
	struct fg_tex lumas[2][FG_PYR_LEVELS];
	struct fg_tex flow_pyr[FG_PYR_LEVELS];
	struct fg_tex flow_smooth_tex;
	struct fg_tex flow_rife_tex;
	struct fg_tex mask_rife_tex;
	struct fg_tex ui_mask[2];
	struct fg_buf rgb_buf[2];
	struct fg_buf flow_stage_buf;
	struct fg_buf mask_stage_buf;
	struct fg_tex out_tex;
	int curr_slot;
	bool have_prev;
	double ema_rife_ms;
	uint32_t rife_warmup;
	uint32_t rife_slow_streak;
	int auto_perf_step;
	bool disabled;
	pthread_mutex_t present_lock;
	bool present_lock_init;
	double last_present_ms;
	double ema_in_ms;
};

static struct fg_inst g_insts[FG_MAX_ENTRIES];
static struct fg_dev g_devs[FG_MAX_ENTRIES];

static inline void *dispatch_key(void *obj)
{
	return *(void **)obj;
}

static void read_env_config(void)
{
	const char *m = getenv("EVERLIVE_FG_NATIVE_MULT");
	const char *fs = getenv("EVERLIVE_FG_NATIVE_FLOW_SCALE");
	const char *pf = getenv("EVERLIVE_FG_NATIVE_PERF");
	const char *hp = getenv("EVERLIVE_FG_HUD_PRESET");
	const char *bp = getenv("EVERLIVE_FG_BYPASS");
	const char *shz = getenv("EVERLIVE_FG_SOURCE_HZ");
	if (m && *m) {
		int v = atoi(m);
		if (v >= 1 && v <= 4)
			g_cfg_mult = v;
	}
	if (fs && *fs) {
		float v = (float)atof(fs);
		if (v >= 0.25f && v <= 1.0f)
			g_cfg_flow_scale = v;
	}
	if (pf && *pf)
		g_cfg_perf = atoi(pf) ? 1 : 0;
	if (hp && *hp) {
		int v = atoi(hp);
		if (v >= 0 && v <= 4)
			g_cfg_hud_preset = v;
	}
	if (bp && *bp)
		g_cfg_bypass = atoi(bp) ? 1 : 0;
	if (shz && *shz) {
		double hz = atof(shz);
		if (hz >= 0.0 && hz <= 500.0)
			g_cfg_source_hz = hz;
	}
}

FG_EXPORT void everlive_fg_native_set_config(int mult, float flow_scale, int perf_mode)
{
	pthread_mutex_lock(&g_lock);
	if (mult >= 1 && mult <= 4)
		g_cfg_mult = mult;
	if (flow_scale >= 0.25f && flow_scale <= 1.0f)
		g_cfg_flow_scale = flow_scale;
	g_cfg_perf = perf_mode ? 1 : 0;
	pthread_mutex_unlock(&g_lock);
}

FG_EXPORT void everlive_fg_native_set_ext(int upscale_mode, float sharpness,
					   int hud_preset, int bypass, int freeze)
{
	(void)upscale_mode;
	(void)sharpness;
	pthread_mutex_lock(&g_lock);
	if (hud_preset >= 0 && hud_preset <= 4)
		g_cfg_hud_preset = hud_preset;
	g_cfg_bypass = bypass ? 1 : 0;
	g_cfg_freeze = freeze ? 1 : 0;
	pthread_mutex_unlock(&g_lock);
}

FG_EXPORT void everlive_fg_native_set_source_hz(double source_hz)
{
	pthread_mutex_lock(&g_lock);
	g_cfg_source_hz = (source_hz >= 0.0 && source_hz <= 500.0) ? source_hz : 0.0;
	pthread_mutex_unlock(&g_lock);
}

static struct fg_inst *find_inst(void *obj)
{
	void *k = dispatch_key(obj);
	for (int i = 0; i < FG_MAX_ENTRIES; i++) {
		if (g_insts[i].key == k)
			return &g_insts[i];
	}
	return NULL;
}

static struct fg_dev *find_dev(void *obj)
{
	void *k = dispatch_key(obj);
	for (int i = 0; i < FG_MAX_ENTRIES; i++) {
		if (g_devs[i].key == k)
			return &g_devs[i];
	}
	return NULL;
}

static uint32_t find_mem_type(struct fg_dev *d, uint32_t type_bits, uint32_t props)
{
	VkPhysicalDeviceMemoryProperties mp;
	memset(&mp, 0, sizeof(mp));
	d->inst->get_mem_props(d->phys_dev, &mp);
	for (uint32_t i = 0; i < mp.memoryTypeCount; i++) {
		if ((type_bits & (1U << i)) &&
		    (mp.memoryTypes[i].propertyFlags & props) == props) {
			return i;
		}
	}
	return UINT32_MAX;
}

static bool create_tex(struct fg_dev *d, struct fg_tex *t,
		       uint32_t w, uint32_t h, uint32_t fmt, VkFlags usage)
{
	VkImageCreateInfo ici = {
		.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
		.imageType = VK_IMAGE_TYPE_2D,
		.format = fmt,
		.extent = { w, h, 1 },
		.mipLevels = 1,
		.arrayLayers = 1,
		.samples = VK_SAMPLE_COUNT_1_BIT,
		.tiling = VK_IMAGE_TILING_OPTIMAL,
		.usage = usage,
		.sharingMode = VK_SHARING_MODE_EXCLUSIVE,
		.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
	};
	if (d->create_image(d->device, &ici, NULL, &t->img) != VK_SUCCESS)
		return false;

	VkMemoryRequirements req;
	d->get_img_mem_req(d->device, t->img, &req);
	uint32_t mt = find_mem_type(d, req.memoryTypeBits,
				    VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
	if (mt == UINT32_MAX)
		return false;
	VkMemoryAllocateInfo mai = {
		.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
		.allocationSize = req.size,
		.memoryTypeIndex = mt,
	};
	if (d->alloc_mem(d->device, &mai, NULL, &t->mem) != VK_SUCCESS)
		return false;
	if (d->bind_img_mem(d->device, t->img, t->mem, 0) != VK_SUCCESS)
		return false;

	VkImageViewCreateInfo ivci = {
		.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
		.image = t->img,
		.viewType = VK_IMAGE_VIEW_TYPE_2D,
		.format = fmt,
		.subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
	};
	if (d->create_img_view(d->device, &ivci, NULL, &t->view) != VK_SUCCESS)
		return false;
	t->layout = VK_IMAGE_LAYOUT_UNDEFINED;
	return true;
}

static void destroy_tex(struct fg_dev *d, struct fg_tex *t)
{
	if (t->view)
		d->destroy_img_view(d->device, t->view, NULL);
	if (t->img)
		d->destroy_image(d->device, t->img, NULL);
	if (t->mem)
		d->free_mem(d->device, t->mem, NULL);
	memset(t, 0, sizeof(*t));
}

static bool create_buf(struct fg_dev *d, struct fg_buf *b, VkDeviceSize size, VkFlags usage)
{
	memset(b, 0, sizeof(*b));
	b->size = size;
	VkBufferCreateInfo bci = {
		.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
		.size = size,
		.usage = usage,
		.sharingMode = VK_SHARING_MODE_EXCLUSIVE,
	};
	if (d->create_buffer(d->device, &bci, NULL, &b->buf) != VK_SUCCESS)
		return false;

	VkMemoryRequirements req;
	d->get_buf_mem_req(d->device, b->buf, &req);
	uint32_t mt = find_mem_type(d, req.memoryTypeBits,
				    VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
				    VK_MEMORY_PROPERTY_HOST_COHERENT_BIT |
				    VK_MEMORY_PROPERTY_HOST_CACHED_BIT);
	if (mt == UINT32_MAX) {
		mt = find_mem_type(d, req.memoryTypeBits,
				   VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
				   VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
	}
	if (mt == UINT32_MAX)
		return false;

	VkMemoryAllocateInfo mai = {
		.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
		.allocationSize = req.size,
		.memoryTypeIndex = mt,
	};
	if (d->alloc_mem(d->device, &mai, NULL, &b->mem) != VK_SUCCESS)
		return false;
	if (d->bind_buf_mem(d->device, b->buf, b->mem, 0) != VK_SUCCESS)
		return false;
	if (d->map_mem(d->device, b->mem, 0, VK_WHOLE_SIZE, 0, &b->ptr) != VK_SUCCESS)
		return false;
	return true;
}

static void destroy_buf(struct fg_dev *d, struct fg_buf *b)
{
	if (b->ptr && b->mem)
		d->unmap_mem(d->device, b->mem);
	if (b->buf)
		d->destroy_buffer(d->device, b->buf, NULL);
	if (b->mem)
		d->free_mem(d->device, b->mem, NULL);
	memset(b, 0, sizeof(*b));
}

static void destroy_swapchain_targets(struct fg_dev *d)
{
	for (int i = 0; i < 2; i++) {
		destroy_tex(d, &d->frames[i]);
		destroy_buf(d, &d->rgb_buf[i]);
		for (int l = 0; l < FG_PYR_LEVELS; l++)
			destroy_tex(d, &d->lumas[i][l]);
	}
	for (int l = 0; l < FG_PYR_LEVELS; l++)
		destroy_tex(d, &d->flow_pyr[l]);
	destroy_tex(d, &d->flow_smooth_tex);
	destroy_tex(d, &d->flow_rife_tex);
	destroy_tex(d, &d->mask_rife_tex);
	destroy_tex(d, &d->ui_mask[0]);
	destroy_tex(d, &d->ui_mask[1]);
	d->ui_ready = 0;
	destroy_buf(d, &d->flow_stage_buf);
	destroy_buf(d, &d->mask_stage_buf);
	destroy_tex(d, &d->out_tex);
	d->have_prev = false;
	d->curr_slot = 0;
}

static void transition_image(struct fg_dev *d, void *cmd, VkImage img,
			     uint32_t old_l, uint32_t new_l,
			     VkFlags src_stage, VkFlags dst_stage,
			     VkFlags src_acc, VkFlags dst_acc)
{
	VkImageMemoryBarrier b = {
		.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
		.srcAccessMask = src_acc,
		.dstAccessMask = dst_acc,
		.oldLayout = old_l,
		.newLayout = new_l,
		.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
		.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
		.image = img,
		.subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
	};
	d->cmd_barrier(cmd, src_stage, dst_stage, 0, 0, NULL, 0, NULL, 1, &b);
}

static bool init_compute_pipelines(struct fg_dev *d)
{
	if (d->pipes_ready)
		return true;

	VkSamplerCreateInfo sci = {
		.sType = VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
		.magFilter = VK_FILTER_LINEAR,
		.minFilter = VK_FILTER_LINEAR,
		.mipmapMode = VK_SAMPLER_MIPMAP_MODE_NEAREST,
		.addressModeU = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
		.addressModeV = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
		.addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
	};
	if (d->create_sampler(d->device, &sci, NULL, &d->sampler) != VK_SUCCESS)
		return false;

	/* Descriptor set layouts */
	VkDescriptorSetLayoutBinding luma_b[2] = {
		{ 0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 1, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
	};
	VkDescriptorSetLayoutCreateInfo dsl_ci = {
		.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
		.bindingCount = 2,
		.pBindings = luma_b,
	};
	if (d->create_dsl(d->device, &dsl_ci, NULL, &d->dsl_luma) != VK_SUCCESS)
		return false;

	VkDescriptorSetLayoutBinding flow_b[4] = {
		{ 0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 2, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 3, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
	};
	dsl_ci.bindingCount = 4;
	dsl_ci.pBindings = flow_b;
	if (d->create_dsl(d->device, &dsl_ci, NULL, &d->dsl_flow) != VK_SUCCESS)
		return false;

	VkDescriptorSetLayoutBinding smooth_b[3] = {
		{ 0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 2, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
	};
	dsl_ci.bindingCount = 3;
	dsl_ci.pBindings = smooth_b;
	if (d->create_dsl(d->device, &dsl_ci, NULL, &d->dsl_smooth) != VK_SUCCESS)
		return false;

	VkDescriptorSetLayoutBinding warp_b[4] = {
		{ 0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 2, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 3, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
	};
	dsl_ci.bindingCount = 4;
	dsl_ci.pBindings = warp_b;
	if (d->create_dsl(d->device, &dsl_ci, NULL, &d->dsl_warp) != VK_SUCCESS)
		return false;

	VkDescriptorSetLayoutBinding rgb_down_b[2] = {
		{ 0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
	};
	dsl_ci.bindingCount = 2;
	dsl_ci.pBindings = rgb_down_b;
	if (d->create_dsl(d->device, &dsl_ci, NULL, &d->dsl_rgb_down) != VK_SUCCESS)
		return false;

	VkDescriptorSetLayoutBinding warp_rife_b[6] = {
		{ 0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 2, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 3, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 4, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 5, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
	};
	dsl_ci.bindingCount = 6;
	dsl_ci.pBindings = warp_rife_b;
	if (d->create_dsl(d->device, &dsl_ci, NULL, &d->dsl_warp_rife) != VK_SUCCESS)
		return false;

	VkDescriptorSetLayoutBinding ui_mask_b[4] = {
		{ 0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 2, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
		{ 3, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL },
	};
	dsl_ci.bindingCount = 4;
	dsl_ci.pBindings = ui_mask_b;
	if (d->create_dsl(d->device, &dsl_ci, NULL, &d->dsl_ui_mask) != VK_SUCCESS)
		return false;

	/* Pipeline layouts */
	VkPushConstantRange pc_luma = { VK_SHADER_STAGE_COMPUTE_BIT, 0, 12 };
	VkPushConstantRange pc_flow = { VK_SHADER_STAGE_COMPUTE_BIT, 0, 16 };
	VkPushConstantRange pc_smooth = { VK_SHADER_STAGE_COMPUTE_BIT, 0, 8 };
	VkPushConstantRange pc_warp = { VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(struct fg_warp_push) };

	VkPipelineLayoutCreateInfo pl_ci = {
		.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
		.setLayoutCount = 1,
		.pSetLayouts = &d->dsl_luma,
		.pushConstantRangeCount = 1,
		.pPushConstantRanges = &pc_luma,
	};
	if (d->create_pl(d->device, &pl_ci, NULL, &d->pl_luma) != VK_SUCCESS)
		return false;

	pl_ci.pSetLayouts = &d->dsl_flow;
	pl_ci.pPushConstantRanges = &pc_flow;
	if (d->create_pl(d->device, &pl_ci, NULL, &d->pl_flow) != VK_SUCCESS)
		return false;

	pl_ci.pSetLayouts = &d->dsl_smooth;
	pl_ci.pPushConstantRanges = &pc_smooth;
	if (d->create_pl(d->device, &pl_ci, NULL, &d->pl_smooth) != VK_SUCCESS)
		return false;

	pl_ci.pSetLayouts = &d->dsl_warp;
	pl_ci.pPushConstantRanges = &pc_warp;
	if (d->create_pl(d->device, &pl_ci, NULL, &d->pl_warp) != VK_SUCCESS)
		return false;

	pl_ci.pSetLayouts = &d->dsl_rgb_down;
	pl_ci.pPushConstantRanges = &pc_luma;
	if (d->create_pl(d->device, &pl_ci, NULL, &d->pl_rgb_down) != VK_SUCCESS)
		return false;

	pl_ci.pSetLayouts = &d->dsl_warp_rife;
	pl_ci.pPushConstantRanges = &pc_warp;
	if (d->create_pl(d->device, &pl_ci, NULL, &d->pl_warp_rife) != VK_SUCCESS)
		return false;

	pl_ci.pSetLayouts = &d->dsl_ui_mask;
	pl_ci.pPushConstantRanges = &pc_luma;
	if (d->create_pl(d->device, &pl_ci, NULL, &d->pl_ui_mask) != VK_SUCCESS)
		return false;

	/* Shader modules & compute pipelines */
	const void *codes[7] = {
		fg_luma_down_spv, fg_flow_spv, fg_flow_smooth_spv,
		fg_warp_blend_spv, fg_rgb_down_spv, fg_warp_rife_spv,
		fg_ui_mask_spv
	};
	size_t sizes[7] = {
		fg_luma_down_spv_len, fg_flow_spv_len, fg_flow_smooth_spv_len,
		fg_warp_blend_spv_len, fg_rgb_down_spv_len, fg_warp_rife_spv_len,
		fg_ui_mask_spv_len
	};
	VkPipelineLayout pls[7] = {
		d->pl_luma, d->pl_flow, d->pl_smooth,
		d->pl_warp, d->pl_rgb_down, d->pl_warp_rife,
		d->pl_ui_mask
	};
	VkPipeline *out_pipes[7] = {
		&d->pipe_luma, &d->pipe_flow, &d->pipe_smooth,
		&d->pipe_warp, &d->pipe_rgb_down, &d->pipe_warp_rife,
		&d->pipe_ui_mask
	};

	for (int i = 0; i < 7; i++) {
		VkShaderModule sm = 0;
		VkShaderModuleCreateInfo sm_ci = {
			.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
			.codeSize = sizes[i],
			.pCode = (const uint32_t *)codes[i],
		};
		if (d->create_shader(d->device, &sm_ci, NULL, &sm) != VK_SUCCESS)
			return false;
		VkComputePipelineCreateInfo cp_ci = {
			.sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
			.stage = {
				.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
				.stage = VK_SHADER_STAGE_COMPUTE_BIT,
				.module = sm,
				.pName = "main",
			},
			.layout = pls[i],
		};
		VkResult pr = d->create_pipes(d->device, 0, 1, &cp_ci, NULL, out_pipes[i]);
		d->destroy_shader(d->device, sm, NULL);
		if (pr != VK_SUCCESS)
			return false;
	}

	/* Descriptor pool & 22 sets */
	VkDescriptorPoolSize pool_sz[3] = {
		{ VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 60 },
		{ VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 26 },
		{ VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 4 },
	};
	VkDescriptorPoolCreateInfo dp_ci = {
		.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
		.maxSets = 22,
		.poolSizeCount = 3,
		.pPoolSizes = pool_sz,
	};
	if (d->create_dp(d->device, &dp_ci, NULL, &d->dp) != VK_SUCCESS)
		return false;

	VkDescriptorSetLayout layouts[22] = {
		d->dsl_luma, d->dsl_luma, d->dsl_luma,
		d->dsl_luma, d->dsl_luma, d->dsl_luma,
		d->dsl_flow, d->dsl_flow, d->dsl_flow,
		d->dsl_flow, d->dsl_flow, d->dsl_flow,
		d->dsl_smooth, d->dsl_smooth,
		d->dsl_warp, d->dsl_warp,
		d->dsl_rgb_down, d->dsl_rgb_down,
		d->dsl_warp_rife, d->dsl_warp_rife,
		d->dsl_ui_mask, d->dsl_ui_mask,
	};
	VkDescriptorSet sets[22];
	VkDescriptorSetAllocateInfo ds_ai = {
		.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
		.descriptorPool = d->dp,
		.descriptorSetCount = 22,
		.pSetLayouts = layouts,
	};
	if (d->alloc_ds(d->device, &ds_ai, sets) != VK_SUCCESS)
		return false;
	for (int s = 0; s < 2; s++) {
		for (int l = 0; l < FG_PYR_LEVELS; l++) {
			d->ds_luma[s][l] = sets[s * FG_PYR_LEVELS + l];
			d->ds_flow[s][l] = sets[6 + s * FG_PYR_LEVELS + l];
		}
		d->ds_smooth[s] = sets[12 + s];
		d->ds_warp[s] = sets[14 + s];
		d->ds_rgb_down[s] = sets[16 + s];
		d->ds_warp_rife[s] = sets[18 + s];
		d->ds_ui_mask[s] = sets[20 + s];
	}

	/* Command pool, command buffers, sync primitives */
	VkCommandPoolCreateInfo cp_pool = {
		.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
		.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
		.queueFamilyIndex = d->queue_family,
	};
	if (d->create_cmd_pool(d->device, &cp_pool, NULL, &d->cmd_pool) != VK_SUCCESS)
		return false;

	void *cmds[1 + FG_MAX_MULT];
	VkCommandBufferAllocateInfo cb_ai = {
		.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
		.commandPool = d->cmd_pool,
		.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
		.commandBufferCount = 1 + FG_MAX_MULT,
	};
	if (d->alloc_cmd_bufs(d->device, &cb_ai, cmds) != VK_SUCCESS)
		return false;
	d->cmd_prep = cmds[0];
	for (int i = 0; i < FG_MAX_MULT; i++)
		d->cmd_gen[i] = cmds[1 + i];

	VkSemaphoreCreateInfo sem_ci = { .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO };
	if (d->create_sem(d->device, &sem_ci, NULL, &d->sem_prep) != VK_SUCCESS ||
	    d->create_sem(d->device, &sem_ci, NULL, &d->sem_acq) != VK_SUCCESS)
		return false;
	for (int i = 0; i < FG_MAX_MULT; i++) {
		if (d->create_sem(d->device, &sem_ci, NULL, &d->sem_gen[i]) != VK_SUCCESS)
			return false;
	}

	VkFenceCreateInfo f_ci = {
		.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
		.flags = VK_FENCE_CREATE_SIGNALED_BIT,
	};
	if (d->create_fence(d->device, &f_ci, NULL, &d->fence_frame) != VK_SUCCESS)
		return false;
	for (int i = 0; i < 2; i++) {
		if (d->create_fence(d->device, &f_ci, NULL, &d->fence_slot[i]) != VK_SUCCESS)
			return false;
	}

	d->rife = everlive_fg_rife_create(NULL);
	d->rife_lite = everlive_fg_rife_create("rife-lite");
	d->pipes_ready = true;
	return true;
}

static void update_swapchain_descriptors(struct fg_dev *d)
{
	for (int s = 0; s < 2; s++) {
		int prev = 1 - s;
		int curr = s;

		for (int l = 0; l < FG_PYR_LEVELS; l++) {
			VkImageView src_view = (l == 0) ? d->frames[curr].view : d->lumas[curr][l - 1].view;
			VkDescriptorImageInfo luma_in = { d->sampler, src_view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
			VkDescriptorImageInfo luma_out = { 0, d->lumas[curr][l].view, VK_IMAGE_LAYOUT_GENERAL };
			VkWriteDescriptorSet wl[2] = {
				{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_luma[s][l], 0, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &luma_in, NULL, NULL },
				{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_luma[s][l], 1, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, &luma_out, NULL, NULL },
			};
			d->update_ds(d->device, 2, wl, 0, NULL);

			VkImageView coarse_view = (l < FG_PYR_LEVELS - 1) ? d->flow_pyr[l + 1].view : d->lumas[curr][l].view;
			VkDescriptorImageInfo flow_p = { d->sampler, d->lumas[prev][l].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
			VkDescriptorImageInfo flow_c = { d->sampler, d->lumas[curr][l].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
			VkDescriptorImageInfo flow_coarse = { d->sampler, coarse_view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
			VkDescriptorImageInfo flow_o = { 0, d->flow_pyr[l].view, VK_IMAGE_LAYOUT_GENERAL };
			VkWriteDescriptorSet wf[4] = {
				{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_flow[s][l], 0, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &flow_p, NULL, NULL },
				{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_flow[s][l], 1, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &flow_c, NULL, NULL },
				{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_flow[s][l], 2, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &flow_coarse, NULL, NULL },
				{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_flow[s][l], 3, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, &flow_o, NULL, NULL },
			};
			d->update_ds(d->device, 4, wf, 0, NULL);
		}

		VkDescriptorImageInfo sm_raw = { d->sampler, d->flow_pyr[0].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorImageInfo sm_luma = { d->sampler, d->lumas[curr][0].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorImageInfo sm_out = { 0, d->flow_smooth_tex.view, VK_IMAGE_LAYOUT_GENERAL };
		VkWriteDescriptorSet ws[3] = {
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_smooth[s], 0, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &sm_raw, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_smooth[s], 1, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &sm_luma, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_smooth[s], 2, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, &sm_out, NULL, NULL },
		};
		d->update_ds(d->device, 3, ws, 0, NULL);

		VkDescriptorImageInfo wp = { d->sampler, d->frames[prev].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorImageInfo wc = { d->sampler, d->frames[curr].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorImageInfo wfl = { d->sampler, d->flow_smooth_tex.view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorImageInfo wo = { 0, d->out_tex.view, VK_IMAGE_LAYOUT_GENERAL };
		VkWriteDescriptorSet ww[4] = {
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp[s], 0, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &wp, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp[s], 1, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &wc, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp[s], 2, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &wfl, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp[s], 3, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, &wo, NULL, NULL },
		};
		d->update_ds(d->device, 4, ww, 0, NULL);

		VkDescriptorImageInfo rgbd_in = { d->sampler, d->frames[curr].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorBufferInfo rgbd_out = { d->rgb_buf[curr].buf, 0, d->rgb_buf[curr].size };
		VkWriteDescriptorSet wrd[2] = {
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_rgb_down[s], 0, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &rgbd_in, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_rgb_down[s], 1, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, NULL, &rgbd_out, NULL },
		};
		d->update_ds(d->device, 2, wrd, 0, NULL);

		VkDescriptorImageInfo rfl = { d->sampler, d->flow_rife_tex.view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorImageInfo rms = { d->sampler, d->mask_rife_tex.view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorImageInfo uic = { d->sampler, d->ui_mask[curr].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkWriteDescriptorSet wwr[6] = {
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp_rife[s], 0, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &wp, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp_rife[s], 1, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &wc, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp_rife[s], 2, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &rfl, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp_rife[s], 3, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &rms, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp_rife[s], 4, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, &wo, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_warp_rife[s], 5, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &uic, NULL, NULL },
		};
		d->update_ds(d->device, 6, wwr, 0, NULL);

		VkDescriptorImageInfo uip = { d->sampler, d->ui_mask[prev].view, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
		VkDescriptorImageInfo uio = { 0, d->ui_mask[curr].view, VK_IMAGE_LAYOUT_GENERAL };
		VkWriteDescriptorSet wui[4] = {
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_ui_mask[s], 0, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &wp, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_ui_mask[s], 1, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &wc, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_ui_mask[s], 2, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &uip, NULL, NULL },
			{ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, d->ds_ui_mask[s], 3, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, &uio, NULL, NULL },
		};
		d->update_ds(d->device, 4, wui, 0, NULL);
	}
}

static uint32_t align_down_64(uint32_t v)
{
	uint32_t a = (v / 64U) * 64U;
	return (a < 128U) ? 128U : a;
}

static bool ensure_swapchain_targets(struct fg_dev *d, uint32_t w, uint32_t h, uint32_t fmt)
{
	if (!init_compute_pipelines(d))
		return false;
	if (d->device_wait_idle)
		d->device_wait_idle(d->device);
	destroy_swapchain_targets(d);

	d->sw_w = w;
	d->sw_h = h;
	d->sw_format = fmt;
	d->is_bgra = (fmt == VK_FORMAT_B8G8R8A8_UNORM || fmt == VK_FORMAT_B8G8R8A8_SRGB);
	d->rife_warmup = 0;
	d->ema_rife_ms = 0.0;
	d->rife_slow_streak = 0;
	d->auto_perf_step = 0;

	float fs = g_cfg_flow_scale * 0.5f;
	if (g_cfg_perf && fs > 0.25f)
		fs = 0.25f;
	d->flow_w = (uint32_t)((float)w * fs);
	d->flow_h = (uint32_t)((float)h * fs);
	if (d->flow_w < 64) d->flow_w = 64;
	if (d->flow_h < 64) d->flow_h = 64;

	float rfs = (g_cfg_source_hz > 90.0) ? 0.10f :
		    ((g_cfg_perf || g_cfg_flow_scale <= 0.65f) ? 0.23f : 0.25f);
	if (g_cfg_source_hz > 90.0 && d->rife_lite) {
		uint32_t rw = ((uint32_t)((float)w * rfs) / 32U) * 32U;
		uint32_t rh = ((uint32_t)((float)h * rfs) / 32U) * 32U;
		d->rife_w = (rw < 128U) ? 128U : rw;
		d->rife_h = (rh < 128U) ? 128U : rh;
	} else {
		d->rife_w = align_down_64((uint32_t)((float)w * rfs));
		d->rife_h = align_down_64((uint32_t)((float)h * rfs));
	}

	for (int l = 0; l < FG_PYR_LEVELS; l++) {
		uint32_t pw = d->flow_w >> l;
		uint32_t ph = d->flow_h >> l;
		d->pyr_w[l] = (pw < 16) ? 16 : pw;
		d->pyr_h[l] = (ph < 16) ? 16 : ph;
	}

	uint32_t frame_fmt = d->is_bgra ? VK_FORMAT_B8G8R8A8_UNORM : VK_FORMAT_R8G8B8A8_UNORM;
	for (int i = 0; i < 2; i++) {
		if (!create_tex(d, &d->frames[i], w, h, frame_fmt,
				VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT))
			return false;
		if (!create_buf(d, &d->rgb_buf[i], (VkDeviceSize)d->rife_w * d->rife_h * 3ULL * sizeof(float),
				VK_BUFFER_USAGE_STORAGE_BUFFER_BIT))
			return false;
		for (int l = 0; l < FG_PYR_LEVELS; l++) {
			if (!create_tex(d, &d->lumas[i][l], d->pyr_w[l], d->pyr_h[l], VK_FORMAT_R16F,
					VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT))
				return false;
		}
	}
	for (int l = 0; l < FG_PYR_LEVELS; l++) {
		if (!create_tex(d, &d->flow_pyr[l], d->pyr_w[l], d->pyr_h[l], VK_FORMAT_R16G16B16A16_SFLOAT,
				VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT))
			return false;
	}
	if (!create_tex(d, &d->flow_smooth_tex, d->pyr_w[0], d->pyr_h[0], VK_FORMAT_R16G16B16A16_SFLOAT,
			VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT))
		return false;
	d->ui_w = (w / 2U < 64U) ? 64U : (w / 2U);
	d->ui_h = (h / 2U < 64U) ? 64U : (h / 2U);
	d->ui_ready = 0;

	if (!create_tex(d, &d->flow_rife_tex, d->rife_w, d->rife_h, VK_FORMAT_R16G16B16A16_SFLOAT,
			VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT))
		return false;
	if (!create_tex(d, &d->mask_rife_tex, d->rife_w, d->rife_h, VK_FORMAT_R16F,
			VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT))
		return false;
	for (int i = 0; i < 2; i++) {
		if (!create_tex(d, &d->ui_mask[i], d->ui_w, d->ui_h, VK_FORMAT_R8_UNORM,
				VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT))
			return false;
	}
	if (!create_buf(d, &d->flow_stage_buf, (VkDeviceSize)d->rife_w * d->rife_h * 8ULL,
			VK_BUFFER_USAGE_TRANSFER_SRC_BIT))
		return false;
	if (!create_buf(d, &d->mask_stage_buf, (VkDeviceSize)d->rife_w * d->rife_h * 2ULL,
			VK_BUFFER_USAGE_TRANSFER_SRC_BIT))
		return false;
	if (!create_tex(d, &d->out_tex, w, h, VK_FORMAT_R8G8B8A8_UNORM,
			VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_SAMPLED_BIT))
		return false;

	update_swapchain_descriptors(d);
	return true;
}

/* ------------------------------------------------------------------ */
/* Vulkan hooks                                                        */
/* ------------------------------------------------------------------ */

static VkResult hooked_create_swapchain(void *device,
				      const VkSwapchainCreateInfoKHR *pCreateInfo,
				      const void *pAllocator,
				      VkSwapchainKHR *pSwapchain)
{
	struct fg_dev *d = find_dev(device);
	if (!d)
		return VK_ERROR_INITIALIZATION_FAILED;
	if (d->disabled)
		return d->next_create_swapchain(device, pCreateInfo, pAllocator, pSwapchain);

	VkSwapchainCreateInfoKHR ci = *pCreateInfo;
	ci.imageUsage |= VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
	bool try_mailbox = (getenv("EVERLIVE_FG_MAILBOX") != NULL);
	if (try_mailbox)
		ci.presentMode = 1U; /* VK_PRESENT_MODE_MAILBOX_KHR */
	uint32_t want_imgs = (uint32_t)(g_cfg_mult + 5);
	if (want_imgs < 8)
		want_imgs = 8;
	if (ci.minImageCount < want_imgs)
		ci.minImageCount = want_imgs;

	VkResult res = d->next_create_swapchain(device, &ci, pAllocator, pSwapchain);
	if (res != VK_SUCCESS) {
		ci = *pCreateInfo;
		ci.imageUsage |= VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
		if (ci.minImageCount < (uint32_t)(g_cfg_mult + 1))
			ci.minImageCount = (uint32_t)(g_cfg_mult + 1);
		res = d->next_create_swapchain(device, &ci, pAllocator, pSwapchain);
	}
	if (res != VK_SUCCESS) {
		/* Retry without bumping minImageCount in case driver caps it */
		ci = *pCreateInfo;
		ci.imageUsage |= VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
		res = d->next_create_swapchain(device, &ci, pAllocator, pSwapchain);
	}
	if (res == VK_SUCCESS) {
		fprintf(stderr, "[EVERLIVE-FG-NATIVE] Swapchain %ux%u fmt=%u colorspace=%u imgs=%u pm=%u\n",
			ci.imageExtent.width, ci.imageExtent.height,
			ci.imageFormat, ci.imageColorSpace, ci.minImageCount, (unsigned)ci.presentMode);
		pthread_mutex_lock(&g_lock);
		if (d->present_lock_init)
			pthread_mutex_lock(&d->present_lock);
		d->swapchain = *pSwapchain;
		d->use_mailbox = (ci.presentMode == 1U);
		d->sw_img_count = FG_MAX_SW_IMAGES;
		if (d->next_get_swapchain_images(device, *pSwapchain, &d->sw_img_count, d->sw_imgs) != VK_SUCCESS)
			d->sw_img_count = 0;
		if (!ensure_swapchain_targets(d, ci.imageExtent.width, ci.imageExtent.height, ci.imageFormat)) {
			destroy_swapchain_targets(d);
			d->sw_img_count = 0;
		}
		if (d->present_lock_init)
			pthread_mutex_unlock(&d->present_lock);
		pthread_mutex_unlock(&g_lock);
	}
	return res;
}

static void hooked_destroy_swapchain(void *device, VkSwapchainKHR swapchain, const void *pAllocator)
{
	struct fg_dev *d = find_dev(device);
	if (!d)
		return;
	if (d->disabled) {
		d->next_destroy_swapchain(device, swapchain, pAllocator);
		return;
	}
	pthread_mutex_lock(&g_lock);
	if (d->swapchain == swapchain) {
		if (d->present_lock_init)
			pthread_mutex_lock(&d->present_lock);
		if (d->device_wait_idle)
			d->device_wait_idle(device);
		destroy_swapchain_targets(d);
		d->swapchain = 0;
		d->sw_img_count = 0;
		if (d->present_lock_init)
			pthread_mutex_unlock(&d->present_lock);
	}
	pthread_mutex_unlock(&g_lock);
	d->next_destroy_swapchain(device, swapchain, pAllocator);
}

static VkResult hooked_queue_present_locked(struct fg_dev *d, void *queue, const VkPresentInfoKHR *pPresentInfo)
{
	if (d->disabled || native_layer_disabled() ||
	    !d->pipes_ready || !pPresentInfo || pPresentInfo->swapchainCount != 1 ||
	    pPresentInfo->pSwapchains[0] != d->swapchain || d->sw_img_count == 0) {
		return d->next_queue_present(queue, pPresentInfo);
	}

	if (g_cfg_bypass)
		return d->next_queue_present(queue, pPresentInfo);

	if (g_cfg_freeze && d->have_prev) {
		uint32_t frozen_idx = pPresentInfo->pImageIndices[0];
		if (frozen_idx < d->sw_img_count) {
			d->wait_fences(d->device, 1, &d->fence_frame, 1, 2000000000ULL);
			d->reset_fences(d->device, 1, &d->fence_frame);
			int last_s = 1 - d->curr_slot;
			VkImage dst_img = d->sw_imgs[frozen_idx];
			d->reset_cmd(d->cmd_prep, 0);
			VkCommandBufferBeginInfo bi_f = {
				.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
				.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
			};
			d->begin_cmd(d->cmd_prep, &bi_f);
			transition_image(d, d->cmd_prep, d->frames[last_s].img,
					 d->frames[last_s].layout, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
					 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
					 0, VK_ACCESS_TRANSFER_READ_BIT);
			transition_image(d, d->cmd_prep, dst_img,
					 VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
					 VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
					 0, VK_ACCESS_TRANSFER_WRITE_BIT);
			VkImageCopy cp_f = {
				.srcSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
				.dstSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
				.extent = { d->sw_w, d->sw_h, 1 },
			};
			d->cmd_copy_image(d->cmd_prep,
					  d->frames[last_s].img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
					  dst_img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
					  1, &cp_f);
			transition_image(d, d->cmd_prep, d->frames[last_s].img,
					 VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
					 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
					 VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_SHADER_READ_BIT);
			d->frames[last_s].layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
			transition_image(d, d->cmd_prep, dst_img,
					 VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
					 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,
					 VK_ACCESS_TRANSFER_WRITE_BIT, 0);
			d->end_cmd(d->cmd_prep);
			VkFlags f_wait_stages[8];
			uint32_t f_wc = pPresentInfo->waitSemaphoreCount;
			if (f_wc > 8) f_wc = 8;
			for (uint32_t i = 0; i < f_wc; i++)
				f_wait_stages[i] = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
			VkSubmitInfo sub_f = {
				.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
				.waitSemaphoreCount = f_wc,
				.pWaitSemaphores = f_wc ? pPresentInfo->pWaitSemaphores : NULL,
				.pWaitDstStageMask = f_wc ? f_wait_stages : NULL,
				.commandBufferCount = 1,
				.pCommandBuffers = (const void *)&d->cmd_prep,
				.signalSemaphoreCount = 1,
				.pSignalSemaphores = &d->sem_prep,
			};
			d->queue_submit(queue, 1, &sub_f, d->fence_frame);
			VkPresentInfoKHR pi_f = *pPresentInfo;
			pi_f.waitSemaphoreCount = 1;
			pi_f.pWaitSemaphores = &d->sem_prep;
			return d->next_queue_present(queue, &pi_f);
		}
	}

	int mult = g_cfg_mult;
	int hud_preset = g_cfg_hud_preset;

	double t_present_start = fg_now_ms();
	if (d->last_present_ms > 0.0) {
		double dt_in = t_present_start - d->last_present_ms;
		if (dt_in > 1.0 && dt_in < 200.0) {
			/* Frametime reset multiplier: snap immediately on mode/cadence jumps */
			if (d->ema_in_ms < 0.01 || dt_in > d->ema_in_ms * 1.8 || dt_in < d->ema_in_ms * 0.55)
				d->ema_in_ms = dt_in;
			else
				d->ema_in_ms = d->ema_in_ms * 0.85 + dt_in * 0.15;
		}
	}
	d->last_present_ms = t_present_start;

	/* Base framerate threshold: below ~19 FPS (loading screens / stalls), pass through cleanly */
	if (d->ema_in_ms > 52.0 || (g_cfg_source_hz > 1.0 && g_cfg_source_hz < 19.0)) {
		d->have_prev = false;
		return d->next_queue_present(queue, pPresentInfo);
	}

	bool high_hz = (g_cfg_source_hz > 90.0 || (d->ema_in_ms > 1.0 && d->ema_in_ms < 11.0));

	if (mult < 1)
		mult = 1;
	if (mult > FG_MAX_MULT)
		mult = FG_MAX_MULT;
	if (mult < 2)
		return d->next_queue_present(queue, pPresentInfo);
	if (d->sw_img_count < 3)
		return d->next_queue_present(queue, pPresentInfo);

	uint32_t real_idx = pPresentInfo->pImageIndices[0];
	if (real_idx >= d->sw_img_count)
		return d->next_queue_present(queue, pPresentInfo);

	int s = d->curr_slot;
	int prev = 1 - s;
	VkImage real_img = d->sw_imgs[real_idx];

	d->wait_fences(d->device, 1, &d->fence_frame, 1, 2000000000ULL);
	d->reset_fences(d->device, 1, &d->fence_frame);

	/* 1. Copy real swapchain image -> frames[s] and compute luma + flow */
	d->reset_cmd(d->cmd_prep, 0);
	VkCommandBufferBeginInfo bi = {
		.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
		.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
	};
	d->begin_cmd(d->cmd_prep, &bi);

	transition_image(d, d->cmd_prep, real_img,
			 VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
			 VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
			 0, VK_ACCESS_TRANSFER_READ_BIT);
	transition_image(d, d->cmd_prep, d->frames[s].img,
			 d->frames[s].layout, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
			 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
			 0, VK_ACCESS_TRANSFER_WRITE_BIT);

	VkImageCopy copy_in = {
		.srcSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
		.dstSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
		.extent = { d->sw_w, d->sw_h, 1 },
	};
	d->cmd_copy_image(d->cmd_prep,
			  real_img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
			  d->frames[s].img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
			  1, &copy_in);

	transition_image(d, d->cmd_prep, real_img,
			 VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
			 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,
			 VK_ACCESS_TRANSFER_READ_BIT, 0);
	transition_image(d, d->cmd_prep, d->frames[s].img,
			 VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
			 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
			 VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT);
	d->frames[s].layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;

	/* At >90 Hz (120->240), use fast distilled RIFE-Lite; at <=90 Hz, use fine-tuned
	 * RIFE v4.25-lite unless auto_perf_step==1 stepped down to RIFE-Lite. Never fall back
	 * to the GLSL luma shader when a RIFE model is loaded. */
	struct fg_rife_ctx *rife_ctx = ((high_hz || d->auto_perf_step == 1) && d->rife_lite) ? d->rife_lite : d->rife;
	bool use_rife = (mult >= 2 && rife_ctx != NULL);
	if (mult >= 2 && use_rife) {
		/* Downsample current frame into host-visible RGBA buffer for RIFE ncnn */
		d->cmd_bind_pipe(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pipe_rgb_down);
		d->cmd_bind_ds(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pl_rgb_down, 0, 1, &d->ds_rgb_down[s], 0, NULL);
		uint32_t pc_rgbd[3] = { d->rife_w, d->rife_h, d->is_bgra ? 1U : 0U };
		d->cmd_push(d->cmd_prep, d->pl_rgb_down, VK_SHADER_STAGE_COMPUTE_BIT, 0, 12, pc_rgbd);
		d->cmd_dispatch(d->cmd_prep, (d->rife_w + 15) / 16, (d->rife_h + 15) / 16, 1);

		/* Update persistent multi-frame UI mask */
		if (d->have_prev) {
			if (d->ui_mask[prev].layout == 0) {
				transition_image(d, d->cmd_prep, d->ui_mask[prev].img,
						 0, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
						 VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
						 0, VK_ACCESS_SHADER_READ_BIT);
				d->ui_mask[prev].layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
			}
			transition_image(d, d->cmd_prep, d->ui_mask[s].img,
					 d->ui_mask[s].layout, VK_IMAGE_LAYOUT_GENERAL,
					 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
					 0, VK_ACCESS_SHADER_WRITE_BIT);
			d->cmd_bind_pipe(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pipe_ui_mask);
			d->cmd_bind_ds(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pl_ui_mask, 0, 1, &d->ds_ui_mask[s], 0, NULL);
			uint32_t pc_ui[3] = { d->ui_w, d->ui_h, d->ui_ready ? 0U : 1U };
			d->cmd_push(d->cmd_prep, d->pl_ui_mask, VK_SHADER_STAGE_COMPUTE_BIT, 0, 12, pc_ui);
			d->cmd_dispatch(d->cmd_prep, (d->ui_w + 15) / 16, (d->ui_h + 15) / 16, 1);
			transition_image(d, d->cmd_prep, d->ui_mask[s].img,
					 VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
					 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
					 VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT);
			d->ui_mask[s].layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
			d->ui_ready = 1;
		}
	} else if (mult >= 2) {
		/* Fallback: 3-level Luma pyramid + coarse-to-fine shader flow */
		d->cmd_bind_pipe(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pipe_luma);
		for (int l = 0; l < FG_PYR_LEVELS; l++) {
			transition_image(d, d->cmd_prep, d->lumas[s][l].img,
					 d->lumas[s][l].layout, VK_IMAGE_LAYOUT_GENERAL,
					 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
					 0, VK_ACCESS_SHADER_WRITE_BIT);
			d->cmd_bind_ds(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pl_luma, 0, 1, &d->ds_luma[s][l], 0, NULL);
			uint32_t mode = (l == 0) ? (d->is_bgra ? 1U : 0U) : 2U;
			uint32_t pc_luma[3] = { d->pyr_w[l], d->pyr_h[l], mode };
			d->cmd_push(d->cmd_prep, d->pl_luma, VK_SHADER_STAGE_COMPUTE_BIT, 0, 12, pc_luma);
			d->cmd_dispatch(d->cmd_prep, (d->pyr_w[l] + 15) / 16, (d->pyr_h[l] + 15) / 16, 1);

			transition_image(d, d->cmd_prep, d->lumas[s][l].img,
					 VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
					 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
					 VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT);
			d->lumas[s][l].layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
		}

		if (d->have_prev) {
			d->cmd_bind_pipe(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pipe_flow);
			for (int l = FG_PYR_LEVELS - 1; l >= 0; l--) {
				transition_image(d, d->cmd_prep, d->flow_pyr[l].img,
						 d->flow_pyr[l].layout, VK_IMAGE_LAYOUT_GENERAL,
						 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
						 0, VK_ACCESS_SHADER_WRITE_BIT);
				d->cmd_bind_ds(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pl_flow, 0, 1, &d->ds_flow[s][l], 0, NULL);
				uint32_t has_coarse = (l < FG_PYR_LEVELS - 1) ? 1U : 0U;
				uint32_t pc_flow[4] = { d->pyr_w[l], d->pyr_h[l], has_coarse, (uint32_t)g_cfg_perf };
				d->cmd_push(d->cmd_prep, d->pl_flow, VK_SHADER_STAGE_COMPUTE_BIT, 0, 16, pc_flow);
				d->cmd_dispatch(d->cmd_prep, (d->pyr_w[l] + 15) / 16, (d->pyr_h[l] + 15) / 16, 1);

				transition_image(d, d->cmd_prep, d->flow_pyr[l].img,
						 VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
						 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
						 VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT);
				d->flow_pyr[l].layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
			}

			transition_image(d, d->cmd_prep, d->flow_smooth_tex.img,
					 d->flow_smooth_tex.layout, VK_IMAGE_LAYOUT_GENERAL,
					 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
					 0, VK_ACCESS_SHADER_WRITE_BIT);
			d->cmd_bind_pipe(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pipe_smooth);
			d->cmd_bind_ds(d->cmd_prep, VK_PIPELINE_BIND_POINT_COMPUTE, d->pl_smooth, 0, 1, &d->ds_smooth[s], 0, NULL);
			uint32_t pc_smooth[2] = { d->pyr_w[0], d->pyr_h[0] };
			d->cmd_push(d->cmd_prep, d->pl_smooth, VK_SHADER_STAGE_COMPUTE_BIT, 0, 8, pc_smooth);
			d->cmd_dispatch(d->cmd_prep, (d->pyr_w[0] + 15) / 16, (d->pyr_h[0] + 15) / 16, 1);

			transition_image(d, d->cmd_prep, d->flow_smooth_tex.img,
					 VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
					 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
					 VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT);
			d->flow_smooth_tex.layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
		}
	}
	d->end_cmd(d->cmd_prep);

	VkFlags wait_stages[8];
	uint32_t wc = pPresentInfo->waitSemaphoreCount;
	if (wc > 8) wc = 8;
	for (uint32_t i = 0; i < wc; i++)
		wait_stages[i] = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;

	bool need_prep_sem = (mult < 2) || !d->have_prev || !use_rife;
	bool need_prep_fence = (mult >= 2) && use_rife && d->have_prev;
	VkSubmitInfo sub_prep = {
		.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
		.waitSemaphoreCount = wc,
		.pWaitSemaphores = wc ? pPresentInfo->pWaitSemaphores : NULL,
		.pWaitDstStageMask = wc ? wait_stages : NULL,
		.commandBufferCount = 1,
		.pCommandBuffers = (const void *)&d->cmd_prep,
		.signalSemaphoreCount = need_prep_sem ? 1U : 0U,
		.pSignalSemaphores = need_prep_sem ? &d->sem_prep : NULL,
	};
	d->queue_submit(queue, 1, &sub_prep, need_prep_fence ? d->fence_frame : 0);

	bool rife_ok = false;
	bool signaled_fence = false;
	bool prep_sem_consumed = false;
	if (need_prep_fence) {
		d->wait_fences(d->device, 1, &d->fence_frame, 1, 2000000000ULL);
		d->reset_fences(d->device, 1, &d->fence_frame);
		double t_rife0 = fg_now_ms();
		rife_ok = everlive_fg_rife_run(
			rife_ctx,
			(const float *)d->rgb_buf[prev].ptr,
			(const float *)d->rgb_buf[s].ptr,
			d->rife_w, d->rife_h,
			(uint16_t *)d->flow_stage_buf.ptr,
			(uint16_t *)d->mask_stage_buf.ptr);
		double rife_ms = fg_now_ms() - t_rife0;
		double rife_limit_ms = high_hz ? 7.5 : 16.0;
		if (d->rife_warmup < 8) {
			d->rife_warmup++;
		} else {
			double sample_ms = (rife_ms > rife_limit_ms * 2.5) ? (rife_limit_ms * 2.5) : rife_ms;
			d->ema_rife_ms = (d->ema_rife_ms < 0.01) ? sample_ms : (d->ema_rife_ms * 0.85 + sample_ms * 0.15);
			if (d->rife_warmup == 8) {
				d->rife_warmup++;
				fprintf(stderr,
					"[EVERLIVE-FG-NATIVE] RIFE steady: %s %ux%u (%.2f ms, limit %.1f ms)\n",
					(rife_ctx == d->rife_lite) ? "rife-lite" : "rife-v4.25-lite",
					d->rife_w, d->rife_h, d->ema_rife_ms, rife_limit_ms);
			}
			if (d->ema_rife_ms > rife_limit_ms) {
				if (++d->rife_slow_streak >= 16) {
					double over_ema = d->ema_rife_ms;
					d->rife_slow_streak = 0;
					d->ema_rife_ms = 0.0;
					if (d->auto_perf_step == 0 && rife_ctx != d->rife_lite && d->rife_lite) {
						d->auto_perf_step = 1;
						d->rife_warmup = 0;
						fprintf(stderr,
							"[EVERLIVE-FG-NATIVE] RIFE v4.25-lite exceeded budget (ema=%.2f ms), stepping down to RIFE-Lite\n",
							over_ema);
					}
				}
			} else {
				d->rife_slow_streak = 0;
			}
		}
		if (!rife_ok) {
			VkSubmitInfo empty = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO };
			d->queue_submit(queue, 1, &empty, d->fence_frame);
			signaled_fence = true;
		}
	}

	/* 2. Generate and present (mult - 1) intermediate frames */
	if (mult >= 2 && d->have_prev && (!use_rife || rife_ok)) {
		double give_way_ms = (d->ema_in_ms > 4.0) ? (d->ema_in_ms * 0.85) : 14.5;
		for (int k = 1; k < mult; k++) {
			/* "Made frames give way": never delay the next real capture frame. */
			if ((fg_now_ms() - t_present_start) > give_way_ms)
				break;

			uint32_t gen_idx = 0;
			VkResult ar = d->next_acquire_next_image(
				d->device, d->swapchain, 20000000ULL, d->sem_acq, 0, &gen_idx);
			if ((ar != VK_SUCCESS && ar != VK_SUBOPTIMAL_KHR) || gen_idx >= d->sw_img_count)
				break;

			void *cmd = d->cmd_gen[k - 1];
			d->reset_cmd(cmd, 0);
			d->begin_cmd(cmd, &bi);

			if (use_rife && k == 1) {
				VkBufferImageCopy bic = {
					.imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
					.imageExtent = { d->rife_w, d->rife_h, 1 },
				};
				transition_image(d, cmd, d->flow_rife_tex.img,
						 d->flow_rife_tex.layout, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
						 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
						 0, VK_ACCESS_TRANSFER_WRITE_BIT);
				transition_image(d, cmd, d->mask_rife_tex.img,
						 d->mask_rife_tex.layout, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
						 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
						 0, VK_ACCESS_TRANSFER_WRITE_BIT);
				d->cmd_copy_buf_to_img(cmd, d->flow_stage_buf.buf, d->flow_rife_tex.img,
						       VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &bic);
				d->cmd_copy_buf_to_img(cmd, d->mask_stage_buf.buf, d->mask_rife_tex.img,
						       VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &bic);
				transition_image(d, cmd, d->flow_rife_tex.img,
						 VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
						 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
						 VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT);
				transition_image(d, cmd, d->mask_rife_tex.img,
						 VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
						 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
						 VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT);
				d->flow_rife_tex.layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
				d->mask_rife_tex.layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
			}

			transition_image(d, cmd, d->out_tex.img,
					 d->out_tex.layout, VK_IMAGE_LAYOUT_GENERAL,
					 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
					 0, VK_ACCESS_SHADER_WRITE_BIT);

			if (use_rife) {
				d->cmd_bind_pipe(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, d->pipe_warp_rife);
				d->cmd_bind_ds(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, d->pl_warp_rife, 0, 1, &d->ds_warp_rife[s], 0, NULL);
			} else {
				d->cmd_bind_pipe(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, d->pipe_warp);
				d->cmd_bind_ds(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, d->pl_warp, 0, 1, &d->ds_warp[s], 0, NULL);
			}
			struct fg_warp_push pc_warp;
			double vblank_ms = 1000.0 / 240.0;
			double src_ms_a = (g_cfg_source_hz > 20.0) ? (1000.0 / g_cfg_source_hz)
								   : (d->ema_in_ms > 2.0 ? d->ema_in_ms : 16.67);
			double ideal_ms = src_ms_a * ((double)k / (double)mult);
			double snapped_ms = (double)((long)(ideal_ms / vblank_ms + 0.5)) * vblank_ms;
			float alpha = (float)(snapped_ms / src_ms_a);
			if (alpha < 0.15f) alpha = 0.15f;
			if (alpha > 0.85f) alpha = 0.85f;
			build_warp_push(&pc_warp, d->sw_w, d->sw_h,
					alpha, d->is_bgra, hud_preset,
					d->rife_w, d->rife_h);
			d->cmd_push(cmd, use_rife ? d->pl_warp_rife : d->pl_warp,
				    VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(pc_warp), &pc_warp);
			d->cmd_dispatch(cmd, (d->sw_w + 15) / 16, (d->sw_h + 15) / 16, 1);

			transition_image(d, cmd, d->out_tex.img,
					 VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
					 VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
					 VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT);
			d->out_tex.layout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;

			transition_image(d, cmd, d->sw_imgs[gen_idx],
					 VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
					 VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
					 0, VK_ACCESS_TRANSFER_WRITE_BIT);

			d->cmd_copy_image(cmd,
					  d->out_tex.img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
					  d->sw_imgs[gen_idx], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
					  1, &copy_in);

			transition_image(d, cmd, d->sw_imgs[gen_idx],
					 VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
					 VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,
					 VK_ACCESS_TRANSFER_WRITE_BIT, 0);
			d->end_cmd(cmd);

			VkSemaphore wait_sems[2] = { d->sem_acq, d->sem_prep };
			VkFlags w_masks[2] = { VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT };
			uint32_t n_wait = (!use_rife && k == 1) ? 2U : 1U;
			if (n_wait == 2U)
				prep_sem_consumed = true;
			VkSubmitInfo sub_gen = {
				.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
				.waitSemaphoreCount = n_wait,
				.pWaitSemaphores = wait_sems,
				.pWaitDstStageMask = w_masks,
				.commandBufferCount = 1,
				.pCommandBuffers = (const void *)&cmd,
				.signalSemaphoreCount = 1,
				.pSignalSemaphores = &d->sem_gen[k - 1],
			};
			VkFence f_sig = (k == mult - 1) ? d->fence_frame : 0;
			if (f_sig)
				signaled_fence = true;
			d->queue_submit(queue, 1, &sub_gen, f_sig);

			VkPresentInfoKHR gen_pi = {
				.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
				.waitSemaphoreCount = 1,
				.pWaitSemaphores = &d->sem_gen[k - 1],
				.swapchainCount = 1,
				.pSwapchains = &d->swapchain,
				.pImageIndices = &gen_idx,
			};
			d->next_queue_present(queue, &gen_pi);
			/* Pace intermediate -> next/real frame so 2x/3x on 240 Hz FIFO does not dump
			 * both frames into consecutive VBlanks (1:3 judder). Anchor to t_present_start
			 * and never exceed give_way_ms so the next capture frame is never delayed. */
			double src_ms = (g_cfg_source_hz > 20.0) ? (1000.0 / g_cfg_source_hz)
								 : (d->ema_in_ms > 2.0 ? d->ema_in_ms : 16.67);
			double target_ms = (src_ms * (double)k / (double)mult) - 0.8;
			double max_wait_ms = src_ms * 0.82;
			if (target_ms > max_wait_ms)
				target_ms = max_wait_ms;
			double elapsed_ms = fg_now_ms() - t_present_start;
			double wait_ms = target_ms - elapsed_ms;
			if (wait_ms > 0.3 && wait_ms < 20.0) {
				struct timespec ts = { 0, (long)(wait_ms * 1000000.0) };
				nanosleep(&ts, NULL);
			}
		}
	}

	if (!signaled_fence) {
		VkSubmitInfo empty = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO };
		d->queue_submit(queue, 1, &empty, d->fence_frame);
	}

	/* 3. Present the real current frame */
	bool wait_prep = need_prep_sem && !prep_sem_consumed;
	VkPresentInfoKHR real_pi = *pPresentInfo;
	real_pi.waitSemaphoreCount = wait_prep ? 1U : 0U;
	real_pi.pWaitSemaphores = wait_prep ? &d->sem_prep : NULL;
	VkResult pres_res = d->next_queue_present(queue, &real_pi);

	(void)prev;
	d->curr_slot = 1 - s;
	d->have_prev = true;
	return pres_res;
}

static VkResult hooked_queue_present(void *queue, const VkPresentInfoKHR *pPresentInfo)
{
	struct fg_dev *d = find_dev(queue);
	if (!d)
		return VK_ERROR_INITIALIZATION_FAILED;
	if (d->disabled || !d->present_lock_init)
		return d->next_queue_present(queue, pPresentInfo);
	poll_live_ext_config();
	pthread_mutex_lock(&d->present_lock);
	VkResult res = hooked_queue_present_locked(d, queue, pPresentInfo);
	pthread_mutex_unlock(&d->present_lock);
	return res;
}

static VkResult hooked_create_instance(const void *pCreateInfo, const void *pAllocator, void **pInstance)
{
	read_env_config();
	const VkBaseStruct *cur = (const VkBaseStruct *)pCreateInfo;
	VkLayerInstanceCreateInfo *layer_ci = NULL;
	while (cur) {
		if (cur->sType == VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO) {
			const VkLayerInstanceCreateInfo *lci = (const VkLayerInstanceCreateInfo *)cur;
			if (lci->function == VK_LAYER_LINK_INFO) {
				layer_ci = (VkLayerInstanceCreateInfo *)cur;
				break;
			}
		}
		cur = (const VkBaseStruct *)cur->pNext;
	}
	if (!layer_ci || !layer_ci->u.pLayerInfo)
		return VK_ERROR_INITIALIZATION_FAILED;

	PFN_vkGetInstanceProcAddr next_gipa = layer_ci->u.pLayerInfo->pfnNextGetInstanceProcAddr;
	layer_ci->u.pLayerInfo = layer_ci->u.pLayerInfo->pNext;

	PFN_vkCreateInstance next_ci = (PFN_vkCreateInstance)next_gipa(NULL, "vkCreateInstance");
	if (!next_ci)
		return VK_ERROR_INITIALIZATION_FAILED;

	VkResult res = next_ci(pCreateInfo, pAllocator, pInstance);
	if (res != VK_SUCCESS || native_layer_disabled())
		return res;

	pthread_mutex_lock(&g_lock);
	for (int i = 0; i < FG_MAX_ENTRIES; i++) {
		if (!g_insts[i].key) {
			g_insts[i].key = dispatch_key(*pInstance);
			g_insts[i].instance = *pInstance;
			g_insts[i].next_gipa = next_gipa;
			g_insts[i].next_destroy = (PFN_vkDestroyInstance)next_gipa(*pInstance, "vkDestroyInstance");
			g_insts[i].get_mem_props = (PFN_vkGetPhysicalDeviceMemoryProperties)next_gipa(*pInstance, "vkGetPhysicalDeviceMemoryProperties");
			break;
		}
	}
	pthread_mutex_unlock(&g_lock);
	return VK_SUCCESS;
}

static void hooked_destroy_instance(void *instance, const void *pAllocator)
{
	PFN_vkDestroyInstance next_d = NULL;
	pthread_mutex_lock(&g_lock);
	struct fg_inst *in = find_inst(instance);
	if (in) {
		next_d = in->next_destroy;
		memset(in, 0, sizeof(*in));
	}
	pthread_mutex_unlock(&g_lock);
	if (next_d)
		next_d(instance, pAllocator);
}

static VkResult hooked_create_device(void *physicalDevice, const VkDeviceCreateInfo *pCreateInfo,
				     const void *pAllocator, void **pDevice)
{
	struct fg_inst *in = find_inst(physicalDevice);

	const VkBaseStruct *cur = (const VkBaseStruct *)pCreateInfo;
	VkLayerDeviceCreateInfo *layer_ci = NULL;
	while (cur) {
		if (cur->sType == VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO) {
			const VkLayerDeviceCreateInfo *lci = (const VkLayerDeviceCreateInfo *)cur;
			if (lci->function == VK_LAYER_LINK_INFO) {
				layer_ci = (VkLayerDeviceCreateInfo *)cur;
				break;
			}
		}
		cur = (const VkBaseStruct *)cur->pNext;
	}
	if (!layer_ci || !layer_ci->u.pLayerInfo)
		return VK_ERROR_INITIALIZATION_FAILED;

	PFN_vkGetInstanceProcAddr next_gipa = layer_ci->u.pLayerInfo->pfnNextGetInstanceProcAddr;
	PFN_vkGetDeviceProcAddr next_gdpa = layer_ci->u.pLayerInfo->pfnNextGetDeviceProcAddr;
	layer_ci->u.pLayerInfo = layer_ci->u.pLayerInfo->pNext;

	PFN_vkCreateDevice next_cd = (PFN_vkCreateDevice)next_gipa(in ? in->instance : NULL, "vkCreateDevice");
	if (!next_cd)
		return VK_ERROR_INITIALIZATION_FAILED;

	VkResult res = next_cd(physicalDevice, pCreateInfo, pAllocator, pDevice);
	if (res != VK_SUCCESS)
		return res;

	if (!in || native_layer_disabled()) {
		pthread_mutex_lock(&g_lock);
		for (int i = 0; i < FG_MAX_ENTRIES; i++) {
			if (!g_devs[i].key) {
				struct fg_dev *d = &g_devs[i];
				memset(d, 0, sizeof(*d));
				d->key = dispatch_key(*pDevice);
				d->device = *pDevice;
				d->next_gdpa = next_gdpa;
				d->disabled = true;
				void *fn_destroy = next_gdpa(*pDevice, "vkDestroyDevice");
				void *fn_csw = next_gdpa(*pDevice, "vkCreateSwapchainKHR");
				void *fn_dsw = next_gdpa(*pDevice, "vkDestroySwapchainKHR");
				void *fn_qp = next_gdpa(*pDevice, "vkQueuePresentKHR");
				memcpy((void *)&d->next_destroy, (const void *)&fn_destroy, sizeof(d->next_destroy));
				memcpy((void *)&d->next_create_swapchain, (const void *)&fn_csw, sizeof(d->next_create_swapchain));
				memcpy((void *)&d->next_destroy_swapchain, (const void *)&fn_dsw, sizeof(d->next_destroy_swapchain));
				memcpy((void *)&d->next_queue_present, (const void *)&fn_qp, sizeof(d->next_queue_present));
				break;
			}
		}
		pthread_mutex_unlock(&g_lock);
		return VK_SUCCESS;
	}

	uint32_t qf = (pCreateInfo->queueCreateInfoCount > 0 && pCreateInfo->pQueueCreateInfos)
			      ? pCreateInfo->pQueueCreateInfos[0].queueFamilyIndex
			      : 0U;

	pthread_mutex_lock(&g_lock);
	for (int i = 0; i < FG_MAX_ENTRIES; i++) {
		if (!g_devs[i].key) {
			struct fg_dev *d = &g_devs[i];
			memset(d, 0, sizeof(*d));
			d->key = dispatch_key(*pDevice);
			d->device = *pDevice;
			d->phys_dev = physicalDevice;
			d->inst = in;
			d->queue_family = qf;
			d->next_gdpa = next_gdpa;
			pthread_mutex_init(&d->present_lock, NULL);
			d->present_lock_init = true;

#define LOAD_DEV(field, name) d->field = (typeof(d->field))next_gdpa(*pDevice, name)
			LOAD_DEV(next_destroy, "vkDestroyDevice");
			LOAD_DEV(next_create_swapchain, "vkCreateSwapchainKHR");
			LOAD_DEV(next_destroy_swapchain, "vkDestroySwapchainKHR");
			LOAD_DEV(next_get_swapchain_images, "vkGetSwapchainImagesKHR");
			LOAD_DEV(next_acquire_next_image, "vkAcquireNextImageKHR");
			LOAD_DEV(next_queue_present, "vkQueuePresentKHR");
			LOAD_DEV(queue_submit, "vkQueueSubmit");
			LOAD_DEV(device_wait_idle, "vkDeviceWaitIdle");
			LOAD_DEV(create_cmd_pool, "vkCreateCommandPool");
			LOAD_DEV(destroy_cmd_pool, "vkDestroyCommandPool");
			LOAD_DEV(alloc_cmd_bufs, "vkAllocateCommandBuffers");
			LOAD_DEV(begin_cmd, "vkBeginCommandBuffer");
			LOAD_DEV(end_cmd, "vkEndCommandBuffer");
			LOAD_DEV(reset_cmd, "vkResetCommandBuffer");
			LOAD_DEV(create_sem, "vkCreateSemaphore");
			LOAD_DEV(destroy_sem, "vkDestroySemaphore");
			LOAD_DEV(create_fence, "vkCreateFence");
			LOAD_DEV(destroy_fence, "vkDestroyFence");
			LOAD_DEV(wait_fences, "vkWaitForFences");
			LOAD_DEV(reset_fences, "vkResetFences");
			LOAD_DEV(create_image, "vkCreateImage");
			LOAD_DEV(destroy_image, "vkDestroyImage");
			LOAD_DEV(get_img_mem_req, "vkGetImageMemoryRequirements");
			LOAD_DEV(create_buffer, "vkCreateBuffer");
			LOAD_DEV(destroy_buffer, "vkDestroyBuffer");
			LOAD_DEV(get_buf_mem_req, "vkGetBufferMemoryRequirements");
			LOAD_DEV(alloc_mem, "vkAllocateMemory");
			LOAD_DEV(free_mem, "vkFreeMemory");
			LOAD_DEV(map_mem, "vkMapMemory");
			LOAD_DEV(unmap_mem, "vkUnmapMemory");
			LOAD_DEV(bind_img_mem, "vkBindImageMemory");
			LOAD_DEV(bind_buf_mem, "vkBindBufferMemory");
			LOAD_DEV(create_img_view, "vkCreateImageView");
			LOAD_DEV(destroy_img_view, "vkDestroyImageView");
			LOAD_DEV(create_sampler, "vkCreateSampler");
			LOAD_DEV(destroy_sampler, "vkDestroySampler");
			LOAD_DEV(create_shader, "vkCreateShaderModule");
			LOAD_DEV(destroy_shader, "vkDestroyShaderModule");
			LOAD_DEV(create_dsl, "vkCreateDescriptorSetLayout");
			LOAD_DEV(destroy_dsl, "vkDestroyDescriptorSetLayout");
			LOAD_DEV(create_pl, "vkCreatePipelineLayout");
			LOAD_DEV(destroy_pl, "vkDestroyPipelineLayout");
			LOAD_DEV(create_pipes, "vkCreateComputePipelines");
			LOAD_DEV(destroy_pipe, "vkDestroyPipeline");
			LOAD_DEV(create_dp, "vkCreateDescriptorPool");
			LOAD_DEV(destroy_dp, "vkDestroyDescriptorPool");
			LOAD_DEV(alloc_ds, "vkAllocateDescriptorSets");
			LOAD_DEV(update_ds, "vkUpdateDescriptorSets");
			LOAD_DEV(cmd_barrier, "vkCmdPipelineBarrier");
			LOAD_DEV(cmd_copy_image, "vkCmdCopyImage");
			LOAD_DEV(cmd_copy_buf_to_img, "vkCmdCopyBufferToImage");
			LOAD_DEV(cmd_bind_pipe, "vkCmdBindPipeline");
			LOAD_DEV(cmd_bind_ds, "vkCmdBindDescriptorSets");
			LOAD_DEV(cmd_push, "vkCmdPushConstants");
			LOAD_DEV(cmd_dispatch, "vkCmdDispatch");
#undef LOAD_DEV
			break;
		}
	}
	pthread_mutex_unlock(&g_lock);
	return VK_SUCCESS;
}

static void hooked_destroy_device(void *device, const void *pAllocator)
{
	PFN_vkDestroyDevice next_d = NULL;
	pthread_mutex_lock(&g_lock);
	struct fg_dev *d = find_dev(device);
	if (d) {
		if (d->present_lock_init)
			pthread_mutex_lock(&d->present_lock);
		if (d->device_wait_idle)
			d->device_wait_idle(device);
		destroy_swapchain_targets(d);
		if (d->rife) {
			everlive_fg_rife_destroy(d->rife);
			d->rife = NULL;
		}
		if (d->rife_lite) {
			everlive_fg_rife_destroy(d->rife_lite);
			d->rife_lite = NULL;
		}
		if (d->pipes_ready) {
			if (d->fence_frame) d->destroy_fence(device, d->fence_frame, NULL);
			for (int i = 0; i < 2; i++) {
				if (d->fence_slot[i]) d->destroy_fence(device, d->fence_slot[i], NULL);
			}
			if (d->sem_prep) d->destroy_sem(device, d->sem_prep, NULL);
			if (d->sem_acq) d->destroy_sem(device, d->sem_acq, NULL);
			for (int i = 0; i < FG_MAX_MULT; i++) {
				if (d->sem_gen[i]) d->destroy_sem(device, d->sem_gen[i], NULL);
			}
			if (d->cmd_pool) d->destroy_cmd_pool(device, d->cmd_pool, NULL);
			if (d->dp) d->destroy_dp(device, d->dp, NULL);
			if (d->pipe_luma) d->destroy_pipe(device, d->pipe_luma, NULL);
			if (d->pipe_flow) d->destroy_pipe(device, d->pipe_flow, NULL);
			if (d->pipe_smooth) d->destroy_pipe(device, d->pipe_smooth, NULL);
			if (d->pipe_warp) d->destroy_pipe(device, d->pipe_warp, NULL);
			if (d->pipe_rgb_down) d->destroy_pipe(device, d->pipe_rgb_down, NULL);
			if (d->pipe_warp_rife) d->destroy_pipe(device, d->pipe_warp_rife, NULL);
			if (d->pipe_ui_mask) d->destroy_pipe(device, d->pipe_ui_mask, NULL);
			if (d->pl_luma) d->destroy_pl(device, d->pl_luma, NULL);
			if (d->pl_flow) d->destroy_pl(device, d->pl_flow, NULL);
			if (d->pl_smooth) d->destroy_pl(device, d->pl_smooth, NULL);
			if (d->pl_warp) d->destroy_pl(device, d->pl_warp, NULL);
			if (d->pl_rgb_down) d->destroy_pl(device, d->pl_rgb_down, NULL);
			if (d->pl_warp_rife) d->destroy_pl(device, d->pl_warp_rife, NULL);
			if (d->pl_ui_mask) d->destroy_pl(device, d->pl_ui_mask, NULL);
			if (d->dsl_luma) d->destroy_dsl(device, d->dsl_luma, NULL);
			if (d->dsl_flow) d->destroy_dsl(device, d->dsl_flow, NULL);
			if (d->dsl_smooth) d->destroy_dsl(device, d->dsl_smooth, NULL);
			if (d->dsl_warp) d->destroy_dsl(device, d->dsl_warp, NULL);
			if (d->dsl_rgb_down) d->destroy_dsl(device, d->dsl_rgb_down, NULL);
			if (d->dsl_warp_rife) d->destroy_dsl(device, d->dsl_warp_rife, NULL);
			if (d->dsl_ui_mask) d->destroy_dsl(device, d->dsl_ui_mask, NULL);
			if (d->sampler) d->destroy_sampler(device, d->sampler, NULL);
		}
		next_d = d->next_destroy;
		if (d->present_lock_init) {
			pthread_mutex_unlock(&d->present_lock);
			pthread_mutex_destroy(&d->present_lock);
		}
		memset(d, 0, sizeof(*d));
	}
	pthread_mutex_unlock(&g_lock);
	if (next_d)
		next_d(device, pAllocator);
}

FG_EXPORT PFN_vkVoidFunction vkGetDeviceProcAddr(void *device, const char *pName)
{
	if (strcmp(pName, "vkGetDeviceProcAddr") == 0)
		return (PFN_vkVoidFunction)vkGetDeviceProcAddr;
	if (strcmp(pName, "vkDestroyDevice") == 0)
		return (PFN_vkVoidFunction)hooked_destroy_device;
	if (strcmp(pName, "vkCreateSwapchainKHR") == 0)
		return (PFN_vkVoidFunction)hooked_create_swapchain;
	if (strcmp(pName, "vkDestroySwapchainKHR") == 0)
		return (PFN_vkVoidFunction)hooked_destroy_swapchain;
	if (strcmp(pName, "vkQueuePresentKHR") == 0)
		return (PFN_vkVoidFunction)hooked_queue_present;

	struct fg_dev *d = device ? find_dev(device) : NULL;
	if (d && d->next_gdpa)
		return d->next_gdpa(device, pName);
	// cppcheck-suppress CastIntegerToAddressAtReturn
	return NULL;
}

FG_EXPORT PFN_vkVoidFunction vkGetInstanceProcAddr(void *instance, const char *pName)
{
	if (strcmp(pName, "vkGetInstanceProcAddr") == 0)
		return (PFN_vkVoidFunction)vkGetInstanceProcAddr;
	if (strcmp(pName, "vkCreateInstance") == 0)
		return (PFN_vkVoidFunction)hooked_create_instance;
	if (strcmp(pName, "vkDestroyInstance") == 0)
		return (PFN_vkVoidFunction)hooked_destroy_instance;
	if (strcmp(pName, "vkCreateDevice") == 0)
		return (PFN_vkVoidFunction)hooked_create_device;
	if (strcmp(pName, "vkGetDeviceProcAddr") == 0)
		return (PFN_vkVoidFunction)vkGetDeviceProcAddr;
	if (strcmp(pName, "vkDestroyDevice") == 0)
		return (PFN_vkVoidFunction)hooked_destroy_device;
	if (strcmp(pName, "vkCreateSwapchainKHR") == 0)
		return (PFN_vkVoidFunction)hooked_create_swapchain;
	if (strcmp(pName, "vkDestroySwapchainKHR") == 0)
		return (PFN_vkVoidFunction)hooked_destroy_swapchain;
	if (strcmp(pName, "vkQueuePresentKHR") == 0)
		return (PFN_vkVoidFunction)hooked_queue_present;

	struct fg_inst *in = instance ? find_inst(instance) : NULL;
	if (in && in->next_gipa)
		return in->next_gipa(instance, pName);
	// cppcheck-suppress CastIntegerToAddressAtReturn
	return NULL;
}

FG_EXPORT VkResult vkNegotiateLoaderLayerInterfaceVersion(VkNegotiateLayerInterface *pVersionStruct)
{
	if (!pVersionStruct || pVersionStruct->sType != LAYER_NEGOTIATE_INTERFACE_STRUCT)
		return VK_ERROR_INITIALIZATION_FAILED;
	if (pVersionStruct->loaderLayerInterfaceVersion > 2)
		pVersionStruct->loaderLayerInterfaceVersion = 2;
	pVersionStruct->pfnGetInstanceProcAddr = vkGetInstanceProcAddr;
	pVersionStruct->pfnGetDeviceProcAddr = vkGetDeviceProcAddr;
	pVersionStruct->pfnGetPhysicalDeviceProcAddr = NULL;
	return VK_SUCCESS;
}
